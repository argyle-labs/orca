use std::sync::OnceLock;
use utils::json::JsonRpcValue;

use anyhow::{Result, anyhow, bail};

use crate::abi::HttpRequest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamLoc {
    Path,
    Query,
    Body,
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
    pub name: &'static str,
    pub description: &'static str,
    pub method: &'static str,
    pub path_template: &'static str,
    pub params: &'static [ParamSpec],
    pub input_schema: &'static str,
    pub output_schema: &'static str,
    pub remote_ok: bool,
    pub required_role: &'static str,
    pub data_mutation: bool,
}

#[derive(Debug)]
pub struct DescriptorTable {
    pub descriptors: &'static [EndpointDescriptor],
    pub defs: &'static str,
    #[doc(hidden)]
    pub defs_cache: OnceLock<JsonRpcValue>,
}

impl DescriptorTable {
    #[must_use]
    pub const fn new(descriptors: &'static [EndpointDescriptor], defs: &'static str) -> Self {
        Self {
            descriptors,
            defs,
            defs_cache: OnceLock::new(),
        }
    }

    pub fn defs_value(&self) -> &JsonRpcValue {
        self.defs_cache.get_or_init(|| {
            if self.defs.trim().is_empty() {
                JsonRpcValue::Object(serde_json::Map::new())
            } else {
                serde_json::from_str(self.defs)
                    .unwrap_or_else(|_| JsonRpcValue::Object(serde_json::Map::new()))
            }
        })
    }

    pub fn find(&self, name: &str) -> Option<&EndpointDescriptor> {
        self.descriptors.iter().find(|d| d.name == name)
    }

    pub fn manifest_json(&self) -> String {
        let defs = self.parsed_defs_for_manifest();
        let tools: Vec<JsonRpcValue> = self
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

    fn parsed_defs_for_manifest(&self) -> JsonRpcValue {
        self.defs_value().clone()
    }
}

fn parse_schema_or_open(text: &str, defs: &JsonRpcValue) -> JsonRpcValue {
    let mut schema: JsonRpcValue = serde_json::from_str(text)
        .unwrap_or_else(|_| serde_json::json!({ "type": "object", "additionalProperties": true }));
    if schema.to_string().contains("$ref")
        && let JsonRpcValue::Object(map) = &mut schema
        && let JsonRpcValue::Object(defs_map) = defs
        && !defs_map.is_empty()
    {
        map.entry("$defs")
            .or_insert_with(|| JsonRpcValue::Object(defs_map.clone()));
    }
    schema
}

#[derive(Clone, Debug)]
pub struct ResolvedEndpoint {
    pub base_url: String,
    pub headers: Vec<(String, String)>,
    pub insecure: bool,
}

pub trait EndpointResolver {
    fn resolve(&self, endpoint: &str) -> Result<ResolvedEndpoint>;
}

pub type Unwrapper = fn(JsonRpcValue) -> Option<JsonRpcValue>;

pub fn execute(
    desc: &EndpointDescriptor,
    table: &DescriptorTable,
    args: &JsonRpcValue,
    resolver: &dyn EndpointResolver,
    unwrap: Option<Unwrapper>,
) -> Result<JsonRpcValue> {
    let defs = table.defs_value();
    validate_against(desc, SchemaSide::Request, args, defs)?;
    let obj = args
        .as_object()
        .ok_or_else(|| anyhow!("{}: args must be a JSON object", desc.name))?;
    let endpoint = obj
        .get("endpoint")
        .and_then(JsonRpcValue::as_str)
        .ok_or_else(|| anyhow!("{}: missing `endpoint`", desc.name))?;
    let target = resolver.resolve(endpoint)?;
    let resp = crate::capsink::http_request(&build_request(desc, obj, target)?)?;
    if !(200..300).contains(&resp.status) {
        let snippet = String::from_utf8_lossy(&resp.body);
        let snippet = snippet.chars().take(512).collect::<String>();
        bail!("{}: HTTP {} — {}", desc.name, resp.status, snippet);
    }
    let parsed: JsonRpcValue = if resp.body.is_empty() {
        JsonRpcValue::Null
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
    value: &JsonRpcValue,
    defs: &JsonRpcValue,
) -> Result<()> {
    let schema: JsonRpcValue = serde_json::from_str(direction.schema(desc))
        .map_err(|e| anyhow!("{}: malformed {} schema: {e}", desc.name, direction.label()))?;
    if let Err(errs) = ::wire::json_validate::validate(value, &schema, defs) {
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
    obj: &serde_json::Map<String, JsonRpcValue>,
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
                let raw = ::wire::json_wire::wire_string(v);
                let placeholder = format!("{{{}}}", p.name);
                path = path.replace(&placeholder, &crate::url::encode(&raw));
            }
            ParamLoc::Query => ::wire::json_wire::push_query(&mut query, p.name, v),
            ParamLoc::Body => {
                body.insert(p.name.to_owned(), v.clone());
            }
            ParamLoc::Header => {
                headers.push((p.name.to_owned(), ::wire::json_wire::wire_string(v)));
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
        headers.push((
            "content-type".into(),
            utils::mime::ContentType::Json.as_str().into(),
        ));
        serde_json::to_vec(&JsonRpcValue::Object(body))?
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
        let tools: JsonRpcValue = serde_json::from_str(&table.manifest_json()).unwrap();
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
        let manifest: Vec<JsonRpcValue> = serde_json::from_str(&TABLE.manifest_json()).unwrap();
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
        let no_ref = parse_schema_or_open(r#"{"type":"string"}"#, &defs);
        assert!(no_ref.get("$defs").is_none());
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
        let m: Vec<JsonRpcValue> = serde_json::from_str(&T.manifest_json()).unwrap();
        assert_eq!(
            m.first()
                .and_then(|v| v.pointer("/input_schema/$defs/Node/type")),
            Some(&serde_json::json!("object"))
        );
    }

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
