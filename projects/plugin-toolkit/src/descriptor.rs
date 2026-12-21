//! Data-driven endpoint executor — the runtime half of the "generate the whole
//! spec as DATA, share one executor" model.
//!
//! This module replaces all of that with **data**: the plugin's `build.rs`
//! emits a table of [`EndpointDescriptor`] (method + path template + params +
//! embedded JSON-Schema *text*), and this one generic executor performs any of
//! them. The same information as data is ~26× smaller embedded (~245× gzipped)
//! than compiled, and a single `serde_json::Value` codec replaces the ~1350
//! monomorphized ser/de pairs. The trade-off is runtime typing: correctness is
//! enforced by validating **every request and every response** against the
//! embedded schema ([`utils::json_validate::validate`]) rather than by the Rust type system.
//!
//! Dependency-light on purpose: the validator is hand-rolled (no `jsonschema`
//! crate), transport is [`crate::capsink::http_request`] (no reqwest/rustls).
//! A descriptor-driven plugin links neither progenitor nor a compiled type per
//! operation — it is the thinnest an API-client plugin can be.
#![allow(clippy::disallowed_types)] // Value is the runtime-typed protocol here.

use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use crate::abi::HttpRequest;

// ── Data model ───────────────────────────────────────────────────────────────

/// Where a parameter rides on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamLoc {
    /// Substituted into the path template (`/nodes/{node}` ← `node`).
    Path,
    /// Appended to the query string (`?full=1`).
    Query,
    /// A member of the JSON request body object.
    Body,
    /// Sent as a request header.
    Header,
}

#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub loc: ParamLoc,
    pub required: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct EndpointDescriptor {
    /// Full orca tool name, e.g. `"proxmox.get_version"`.
    pub name: &'static str,
    pub description: &'static str,
    /// Uppercase HTTP method.
    pub method: &'static str,
    /// Path template with `{param}` placeholders, e.g. `/nodes/{node}/status`.
    pub path_template: &'static str,
    pub params: &'static [ParamSpec],
    /// JSON-Schema text for the args object (an `object` schema whose properties
    /// are the params plus the always-present `endpoint`).
    pub input_schema: &'static str,
    /// JSON-Schema text for the (envelope-unwrapped) response body.
    pub output_schema: &'static str,
    pub remote_ok: bool,
    pub required_role: &'static str,
    pub data_mutation: bool,
}

#[derive(Debug)]
pub struct DescriptorTable {
    pub descriptors: &'static [EndpointDescriptor],
    /// Shared definitions blob (`{"Foo": {…}, …}`) as JSON text. Empty string
    /// or `"{}"` when the surface inlines all schemas.
    pub defs: &'static str,
    #[doc(hidden)]
    pub defs_cache: OnceLock<Value>,
}

impl DescriptorTable {
    /// Construct a table. Use in a `static`:
    /// `static TABLE: DescriptorTable = DescriptorTable::new(&DESCRIPTORS, DEFS);`
    #[must_use]
    pub const fn new(descriptors: &'static [EndpointDescriptor], defs: &'static str) -> Self {
        Self {
            descriptors,
            defs,
            defs_cache: OnceLock::new(),
        }
    }

    /// The parsed shared definitions object, cached after first parse. A blank
    /// or malformed `defs` yields an empty object (schemas with no `$ref` then
    /// still validate; a `$ref` into a missing pool surfaces as a ref error).
    pub fn defs_value(&self) -> &Value {
        self.defs_cache.get_or_init(|| {
            if self.defs.trim().is_empty() {
                Value::Object(serde_json::Map::new())
            } else {
                serde_json::from_str(self.defs)
                    .unwrap_or_else(|_| Value::Object(serde_json::Map::new()))
            }
        })
    }

    /// Find a descriptor by full tool name.
    pub fn find(&self, name: &str) -> Option<&EndpointDescriptor> {
        self.descriptors.iter().find(|d| d.name == name)
    }

    /// The tool manifest (`Vec<ToolDef>`) JSON for this table — the `__manifest`
    /// payload for a descriptor-driven plugin. Each tool's `input_schema` is the
    /// parsed embedded schema; a schema that fails to parse degrades to an open
    /// object so one bad operation never fails the whole `tools/list`.
    pub fn manifest_json(&self) -> String {
        let defs = self.parsed_defs_for_manifest();
        let tools: Vec<Value> = self
            .descriptors
            .iter()
            .map(|d| {
                serde_json::json!({
                    "name": d.name,
                    "description": d.description,
                    "input_schema": parse_schema_or_open(d.input_schema, &defs),
                    "role": d.required_role,
                    "data_mutation": d.data_mutation,
                    "local_only": !d.remote_ok,
                })
            })
            .collect();
        serde_json::to_string(&tools).unwrap_or_else(|_| "[]".to_owned())
    }

    /// Inline `#/$defs` so MCP clients that don't resolve external `$ref` still
    /// get a self-contained input schema. Only attached when the schema uses
    /// `$ref`, to keep the common (ref-free) manifest compact.
    fn parsed_defs_for_manifest(&self) -> Value {
        self.defs_value().clone()
    }
}

fn parse_schema_or_open(text: &str, defs: &Value) -> Value {
    let mut schema: Value = serde_json::from_str(text)
        .unwrap_or_else(|_| serde_json::json!({ "type": "object", "additionalProperties": true }));
    // If the schema references shared defs, embed them as `$defs` so the manifest
    // consumer can resolve them without the pool.
    if schema.to_string().contains("$ref")
        && let Value::Object(map) = &mut schema
        && let Value::Object(defs_map) = defs
        && !defs_map.is_empty()
    {
        map.entry("$defs")
            .or_insert_with(|| Value::Object(defs_map.clone()));
    }
    schema
}

// ── Endpoint resolution ──────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct ResolvedEndpoint {
    /// Absolute base URL with no trailing slash, e.g. `https://pve:8006/api2/json`.
    pub base_url: String,
    /// Headers applied to every request (typically the auth header).
    pub headers: Vec<(String, String)>,
    /// Skip TLS verification (self-signed homelab certs).
    pub insecure: bool,
}

/// Turns the caller's `endpoint` arg into a [`ResolvedEndpoint`]. Implemented by
/// the plugin (usually a lookup of the stored endpoint row → base URL + token).
pub trait EndpointResolver {
    fn resolve(&self, endpoint: &str) -> Result<ResolvedEndpoint>;
}

/// Optional response-envelope peeler (Proxmox's `{"data": …}`). Returns the
/// inner value, or `None` to pass the body through unchanged.
pub type Unwrapper = fn(Value) -> Option<Value>;

// ── Executor ─────────────────────────────────────────────────────────────────

/// Perform `desc` with `args`, validating both request and response against the
/// embedded schemas. This is the whole runtime for a descriptor-driven plugin.
pub fn execute(
    desc: &EndpointDescriptor,
    table: &DescriptorTable,
    args: &Value,
    resolver: &dyn EndpointResolver,
    unwrap: Option<Unwrapper>,
) -> Result<Value> {
    let defs = table.defs_value();
    validate_against(desc, SchemaSide::Request, args, defs)?;
    let obj = args
        .as_object()
        .ok_or_else(|| anyhow!("{}: args must be a JSON object", desc.name))?;
    let endpoint = obj
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{}: missing `endpoint`", desc.name))?;
    let target = resolver.resolve(endpoint)?;
    let resp = crate::capsink::http_request(&build_request(desc, obj, target)?)?;
    if !(200..300).contains(&resp.status) {
        let snippet = String::from_utf8_lossy(&resp.body);
        let snippet = snippet.chars().take(512).collect::<String>();
        bail!("{}: HTTP {} — {}", desc.name, resp.status, snippet);
    }
    let parsed: Value = if resp.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&resp.body)
            .map_err(|e| anyhow!("{}: response is not JSON: {e}", desc.name))?
    };
    let out = match unwrap {
        Some(f) => f(parsed.clone()).unwrap_or(parsed),
        None => parsed,
    };
    validate_against(desc, SchemaSide::Response, &out, defs)?;
    Ok(out)
}

#[derive(Clone, Copy)]
enum SchemaSide {
    Request,
    Response,
}

impl SchemaSide {
    const fn schema(self, desc: &EndpointDescriptor) -> &'static str {
        match self {
            Self::Request => desc.input_schema,
            Self::Response => desc.output_schema,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Request => "input",
            Self::Response => "output",
        }
    }

    const fn failure(self) -> &'static str {
        match self {
            Self::Request => "invalid request",
            Self::Response => "upstream response failed schema validation",
        }
    }
}

fn validate_against(
    desc: &EndpointDescriptor,
    direction: SchemaSide,
    value: &Value,
    defs: &Value,
) -> Result<()> {
    let schema: Value = serde_json::from_str(direction.schema(desc))
        .map_err(|e| anyhow!("{}: malformed {} schema: {e}", desc.name, direction.label()))?;
    if let Err(errs) = ::utils::json_validate::validate(value, &schema, defs) {
        bail!(
            "{}: {}: {}",
            desc.name,
            direction.failure(),
            errs.join("; ")
        );
    }
    Ok(())
}

fn build_request(
    desc: &EndpointDescriptor,
    obj: &serde_json::Map<String, Value>,
    target: ResolvedEndpoint,
) -> Result<HttpRequest> {
    let mut path = desc.path_template.to_owned();
    let mut query: Vec<(String, String)> = Vec::new();
    let mut body = serde_json::Map::new();
    let mut headers = target.headers;
    for p in desc.params {
        let Some(v) = obj.get(p.name).filter(|v| !v.is_null()) else {
            continue;
        };
        match p.loc {
            ParamLoc::Path => {
                let raw = ::utils::json_wire::wire_string(v);
                let placeholder = format!("{{{}}}", p.name);
                path = path.replace(&placeholder, &crate::url::encode(&raw));
            }
            ParamLoc::Query => ::utils::json_wire::push_query(&mut query, p.name, v),
            ParamLoc::Body => {
                body.insert(p.name.to_owned(), v.clone());
            }
            ParamLoc::Header => {
                headers.push((p.name.to_owned(), ::utils::json_wire::wire_string(v)));
            }
        }
    }
    let mut url = crate::url::join(&target.base_url, &path);
    if !query.is_empty() {
        url.push('?');
        url.push_str(&crate::url::query_string(&query));
    }
    let body_bytes = if body.is_empty() {
        Vec::new()
    } else {
        headers.push(("content-type".into(), "application/json".into()));
        serde_json::to_vec(&Value::Object(body))?
    };
    Ok(HttpRequest {
        method: desc.method.to_ascii_uppercase(),
        url,
        headers,
        body: body_bytes,
        timeout_ms: None,
        insecure: target.insecure,
        max_body_bytes: None,
        follow_redirects: true,
        connect_timeout_ms: None,
        retry: None,
        pin_sha256: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn manifest_carries_policy_flags() {
        static DESCRIPTORS: [EndpointDescriptor; 2] = [
            EndpointDescriptor {
                name: "fake.update",
                description: "",
                method: "POST",
                path_template: "/update",
                params: &[],
                input_schema: "{}",
                output_schema: "{}",
                remote_ok: false,
                required_role: "admin",
                data_mutation: true,
            },
            EndpointDescriptor {
                name: "fake.status",
                description: "",
                method: "GET",
                path_template: "/status",
                params: &[],
                input_schema: "{}",
                output_schema: "{}",
                remote_ok: true,
                required_role: "read",
                data_mutation: false,
            },
        ];
        let table = DescriptorTable::new(&DESCRIPTORS, "");
        let tools: Value = serde_json::from_str(&table.manifest_json()).unwrap();
        assert_eq!(tools.pointer("/0/role"), Some(&serde_json::json!("admin")));
        assert_eq!(
            tools.pointer("/0/data_mutation"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            tools.pointer("/0/local_only"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(tools.pointer("/1/role"), Some(&serde_json::json!("read")));
        assert_eq!(
            tools.pointer("/1/data_mutation"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(
            tools.pointer("/1/local_only"),
            Some(&serde_json::json!(false))
        );
    }

    #[test]
    fn manifest_lists_every_descriptor() {
        static DS: &[EndpointDescriptor] = &[EndpointDescriptor {
            name: "demo.get_thing",
            description: "get a thing",
            method: "GET",
            path_template: "/thing/{id}",
            params: &[ParamSpec {
                name: "id",
                loc: ParamLoc::Path,
                required: true,
            }],
            input_schema: r#"{"type":"object","required":["endpoint","id"],"properties":{"endpoint":{"type":"string"},"id":{"type":"string"}}}"#,
            output_schema: r#"{"type":"object"}"#,
            remote_ok: false,
            required_role: "read",
            data_mutation: false,
        }];
        static TABLE: DescriptorTable = DescriptorTable::new(DS, "{}");
        let manifest: Vec<Value> = serde_json::from_str(&TABLE.manifest_json()).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(
            manifest.first().and_then(|v| v.pointer("/name")),
            Some(&serde_json::json!("demo.get_thing"))
        );
        assert_eq!(
            manifest
                .first()
                .and_then(|v| v.pointer("/input_schema/properties/id/type")),
            Some(&serde_json::json!("string"))
        );
    }

    static DS_FIND: &[EndpointDescriptor] = &[EndpointDescriptor {
        name: "demo.get_thing",
        description: "d",
        method: "GET",
        path_template: "/t",
        params: &[],
        input_schema: r#"{"type":"object"}"#,
        output_schema: r#"{"type":"object"}"#,
        remote_ok: false,
        required_role: "read",
        data_mutation: false,
    }];

    #[test]
    fn find_by_name() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        assert!(T.find("demo.get_thing").is_some());
        assert!(T.find("nope").is_none());
    }

    #[test]
    fn defs_value_blank_and_malformed_yield_empty_object() {
        static BLANK: DescriptorTable = DescriptorTable::new(DS_FIND, "   ");
        static BAD: DescriptorTable = DescriptorTable::new(DS_FIND, "{not json");
        static GOOD: DescriptorTable = DescriptorTable::new(DS_FIND, r#"{"A":{"type":"string"}}"#);
        assert_eq!(BLANK.defs_value(), &json!({}));
        assert_eq!(BAD.defs_value(), &json!({}));
        assert_eq!(GOOD.defs_value(), &json!({ "A": { "type": "string" } }));
    }

    #[test]
    fn parse_schema_or_open_embeds_defs_on_ref() {
        let defs = json!({ "Node": { "type": "object" } });
        let with_ref = parse_schema_or_open(r##"{"$ref":"#/components/schemas/Node"}"##, &defs);
        assert_eq!(
            with_ref.pointer("/$defs/Node/type"),
            Some(&serde_json::json!("object"))
        );
        // No $ref ⇒ no $defs injected.
        let no_ref = parse_schema_or_open(r#"{"type":"string"}"#, &defs);
        assert!(no_ref.get("$defs").is_none());
        // Malformed ⇒ open object fallback.
        let bad = parse_schema_or_open("{oops", &defs);
        assert_eq!(bad.pointer("/type"), Some(&serde_json::json!("object")));
        assert_eq!(
            bad.pointer("/additionalProperties"),
            Some(&serde_json::json!(true))
        );
    }

    #[test]
    fn manifest_embeds_defs_for_ref_schema() {
        static DS: &[EndpointDescriptor] = &[EndpointDescriptor {
            name: "demo.node",
            description: "d",
            method: "GET",
            path_template: "/n",
            params: &[],
            input_schema: r##"{"$ref":"#/components/schemas/Node"}"##,
            output_schema: r#"{"type":"object"}"#,
            remote_ok: false,
            required_role: "read",
            data_mutation: false,
        }];
        static T: DescriptorTable = DescriptorTable::new(
            DS,
            r#"{"Node":{"type":"object","properties":{"id":{"type":"string"}}}}"#,
        );
        let m: Vec<Value> = serde_json::from_str(&T.manifest_json()).unwrap();
        assert_eq!(
            m.first()
                .and_then(|v| v.pointer("/input_schema/$defs/Node/type")),
            Some(&serde_json::json!("object"))
        );
    }

    // ── execute() error-path coverage ────────────────────────────────────────

    struct OkResolver;
    impl EndpointResolver for OkResolver {
        fn resolve(&self, _endpoint: &str) -> Result<ResolvedEndpoint> {
            Ok(ResolvedEndpoint {
                base_url: "https://host/api".to_owned(),
                headers: vec![],
                insecure: false,
            })
        }
    }

    struct ErrResolver;
    impl EndpointResolver for ErrResolver {
        fn resolve(&self, _endpoint: &str) -> Result<ResolvedEndpoint> {
            bail!("no such endpoint")
        }
    }

    fn desc_with(input_schema: &'static str) -> EndpointDescriptor {
        EndpointDescriptor {
            name: "demo.op",
            description: "d",
            method: "GET",
            path_template: "/x",
            params: &[],
            input_schema,
            output_schema: r#"{"type":"object"}"#,
            remote_ok: false,
            required_role: "read",
            data_mutation: false,
        }
    }

    #[test]
    fn execute_rejects_malformed_input_schema() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        let d = desc_with("{ not json");
        let err = execute(&d, &T, &json!({}), &OkResolver, None).unwrap_err();
        assert!(err.to_string().contains("malformed input schema"), "{err}");
    }

    #[test]
    fn execute_rejects_invalid_request() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        let d = desc_with(
            r#"{"type":"object","required":["endpoint"],"properties":{"endpoint":{"type":"string"}}}"#,
        );
        let err = execute(&d, &T, &json!({}), &OkResolver, None).unwrap_err();
        assert!(err.to_string().contains("invalid request"), "{err}");
    }

    #[test]
    fn execute_rejects_non_object_args() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        // `true` schema accepts a bare scalar, so the as_object guard fires next.
        let d = desc_with("true");
        let err = execute(&d, &T, &json!(5), &OkResolver, None).unwrap_err();
        assert!(err.to_string().contains("must be a JSON object"), "{err}");
    }

    #[test]
    fn execute_requires_endpoint_arg() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        let d = desc_with("true");
        let err = execute(&d, &T, &json!({}), &OkResolver, None).unwrap_err();
        assert!(err.to_string().contains("missing `endpoint`"), "{err}");
    }

    #[test]
    fn execute_propagates_resolver_error() {
        static T: DescriptorTable = DescriptorTable::new(DS_FIND, "{}");
        let d = desc_with("true");
        let err = execute(&d, &T, &json!({ "endpoint": "e" }), &ErrResolver, None).unwrap_err();
        assert!(err.to_string().contains("no such endpoint"), "{err}");
    }
}
