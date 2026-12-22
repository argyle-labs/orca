use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use utils::json::OpenApiDoc;

use ::openapi::surface::{
    ApiOp, ApiSurface, Base, FORMAT, OpBody, OpOutput, Param, ParamIn, Policy, ResponseKind,
    SurfaceKind, ToolRole,
};
pub use ::openapi::surface::{
    Auth as SurfaceAuth, AuthScheme, EndpointBinding, EndpointFields, ResponseRules,
};
use anyhow::{Context, Result, bail};
use serde_json::Map;

use crate::surface::common::{Markers, tool_policy};
use crate::surface::openapi::{MarkerMap, check_marker_usage, is_write, markers_from_spec_value};

const METHODS: &[&str] = &["get", "put", "post", "delete", "patch"];
const BODY_PARAM: &str = "body";

/// Build scripts need no import outside this module:
///
/// ```
/// use plugin_toolkit_build::surface_table::openapi::{
///     AuthScheme, EndpointBinding, EndpointFields, Options, ResponseRules, SurfaceAuth,
/// };
///
/// let opts = Options {
///     api_root: "/api".into(),
///     auth: Some(SurfaceAuth {
///         scheme: AuthScheme::Header,
///         header: "Authorization".into(),
///         template: "Bearer {}".into(),
///         secret: "token".into(),
///     }),
///     response: ResponseRules::default(),
///     endpoint: EndpointBinding {
///         fields: EndpointFields::default(),
///         ..EndpointBinding::default()
///     },
///     ..Options::default()
/// };
/// assert_eq!(opts.api_root, "/api");
/// ```
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub api_root: String,
    pub auth: Option<SurfaceAuth>,
    pub response: ResponseRules,
    pub endpoint: EndpointBinding,
    pub read_allowlist: Option<PathBuf>,
    pub gated_gets: Option<PathBuf>,
    pub renames: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GetLists {
    pub allow: BTreeSet<String>,
    pub gated: BTreeSet<String>,
}

pub fn generate(
    spec_path: &Path,
    out_dir: &Path,
    surface: &str,
    opts: &Options,
) -> Result<PathBuf> {
    crate::cargo_out::rerun_if_changed(spec_path)?;
    let raw = std::fs::read_to_string(spec_path)
        .with_context(|| format!("read {}", spec_path.display()))?;
    let lists = match (&opts.read_allowlist, &opts.gated_gets) {
        (None, None) => None,
        (allow, gated) => Some(GetLists {
            allow: read_list(allow.as_deref())?,
            gated: read_list(gated.as_deref())?,
        }),
    };
    let (table, warnings) = build(&raw, surface, opts, lists.as_ref())?;
    for w in warnings {
        crate::cargo_out::warning(format_args!("surface_table[{surface}]: {w}"))?;
    }
    super::write(&table, out_dir)
}

pub(crate) fn parse_list(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

fn read_list(path: Option<&Path>) -> Result<BTreeSet<String>> {
    let Some(path) = path else {
        return Ok(BTreeSet::new());
    };
    crate::cargo_out::rerun_if_changed(path)?;
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(parse_list(&text))
}

pub(crate) fn build(
    raw: &str,
    surface: &str,
    opts: &Options,
    lists: Option<&GetLists>,
) -> Result<(ApiSurface, Vec<String>)> {
    let prepared = PreparedSpec::parse(raw, surface)?;
    let CollectedOps {
        mut ops,
        seen,
        unsupported_bodies,
    } = prepared.collect_ops()?;
    let components = prepared.components;
    check_marker_usage(&prepared.markers, &seen, surface)?;
    let mut warnings = Vec::new();
    if unsupported_bodies > 0 {
        warnings.push(format!(
            "{unsupported_bodies} op(s) with a multipart/binary request body omitted"
        ));
    }
    if let Some(lists) = lists {
        classify_gets(&mut ops, lists, &mut warnings)?;
    }
    apply_renames(&mut ops, &opts.renames)?;

    let mut names = BTreeSet::new();
    let mut out: Vec<ApiOp> = Vec::with_capacity(ops.len());
    for (mut op, _) in ops {
        op.tool = format!("{surface}.{}", op.tool);
        if !names.insert(op.tool.clone()) {
            bail!("duplicate tool `{}`", op.tool);
        }
        out.push(op);
    }
    out.sort_by(|a, b| a.tool.cmp(&b.tool));

    let defs = schema_defs(&out, &components)?;
    Ok((
        ApiSurface {
            format: FORMAT.to_owned(),
            surface: surface.to_owned(),
            kind: SurfaceKind::Openapi,
            base: Base {
                api_root: opts.api_root.clone(),
                graphql_path: None,
            },
            auth: opts.auth.clone(),
            response: opts.response.clone(),
            endpoint: opts.endpoint.clone(),
            defs,
            ops: out,
        },
        warnings,
    ))
}

struct PreparedSpec {
    markers: MarkerMap,
    kinds: BTreeMap<(String, String), ResponseKind>,
    lowered: OpenApiDoc,
    spec: OpenApiDoc,
    components: OpenApiDoc,
}

struct CollectedOps {
    ops: Vec<(ApiOp, Markers)>,
    seen: BTreeSet<(String, String)>,
    unsupported_bodies: usize,
}

impl PreparedSpec {
    fn parse(raw: &str, surface: &str) -> Result<Self> {
        let mut value = crate::openapi::parse_spec_value(raw, surface)?;
        let mut markers = MarkerMap::new();
        markers_from_spec_value(&value, &mut markers)?;
        if ::openapi::lower_31::is_31(&value) {
            ::openapi::lower_31::lower_to_30(&mut value)
                .with_context(|| format!("lower 3.1 -> 3.0 for {surface}"))?
                .emit_cargo_warnings(surface, &mut std::io::stdout().lock())?;
        }
        let kinds = response_kinds(&value)?;
        let lowered = value.clone();
        let mut typed: openapiv3::OpenAPI = serde_json::from_value(value)
            .with_context(|| format!("parse {surface} as openapiv3"))?;
        ::openapi::normalize::for_progenitor(&mut typed)
            .emit_cargo_warnings(surface, &mut std::io::stdout().lock())?;
        let spec = serde_json::to_value(&typed).context("re-serialize normalized spec")?;
        let components = spec.get("components").cloned().unwrap_or(OpenApiDoc::Null);
        Ok(Self {
            markers,
            kinds,
            lowered,
            spec,
            components,
        })
    }

    fn collect_ops(&self) -> Result<CollectedOps> {
        let mut collected = CollectedOps {
            ops: Vec::new(),
            seen: BTreeSet::new(),
            unsupported_bodies: 0,
        };
        let Some(paths) = self.spec.get("paths").and_then(OpenApiDoc::as_object) else {
            return Ok(collected);
        };
        for (path, item) in paths {
            for method in METHODS {
                let Some(op) = item.get(*method) else {
                    continue;
                };
                let http = method.to_ascii_uppercase();
                collected.seen.insert((http, path.clone()));
                match self.api_op(path, method, item, op)? {
                    Some(entry) => collected.ops.push(entry),
                    None => collected.unsupported_bodies += 1,
                }
            }
        }
        Ok(collected)
    }

    fn api_op(
        &self,
        path: &str,
        method: &str,
        item: &OpenApiDoc,
        op: &OpenApiDoc,
    ) -> Result<Option<(ApiOp, Markers)>> {
        let http = method.to_ascii_uppercase();
        let output = output_schema(op, &self.components)?;
        let op_id = op
            .get("operationId")
            .and_then(OpenApiDoc::as_str)
            .with_context(|| format!("{http} {path}: no operationId"))?;
        let key = (http.clone(), path.to_owned());
        let mk = self.markers.get(&key).copied().unwrap_or_default();
        let tail = progenitor_ident(op_id);
        let params =
            op_params(item, op, &self.components).with_context(|| format!("{http} {path}"))?;
        let raw_op = self
            .lowered
            .get("paths")
            .and_then(|p| p.get(path))
            .and_then(|i| i.get(method))
            .unwrap_or(op);
        let lowered_components = self.lowered.get("components").unwrap_or(&OpenApiDoc::Null);
        let Some((params, body)) = with_body(params, raw_op, lowered_components)
            .with_context(|| format!("{http} {path}"))?
        else {
            return Ok(None);
        };
        let policy =
            super::derived_policy(&tail, is_write(&http), tool_policy(is_write(&http), mk));
        Ok(Some((
            ApiOp {
                tool: tail,
                response: self.kinds.get(&key).cloned().unwrap_or_default(),
                method: http,
                path: path.to_owned(),
                params,
                body,
                output: output.map(|schema| OpOutput { schema }),
                policy,
                internal: mk.no_tool(),
            },
            mk,
        )))
    }
}

pub(crate) fn progenitor_ident(input: &str) -> String {
    use heck::ToSnakeCase;
    let out = match input {
        "+1" => "plus1".to_owned(),
        "-1" => "minus1".to_owned(),
        _ => input
            .replace('\'', "")
            .replace(|c: char| !unicode_ident::is_xid_continue(c), "-")
            .to_snake_case(),
    };
    let out = match out.chars().next() {
        None => "x".to_owned(),
        Some(c) if unicode_ident::is_xid_start(c) => out,
        Some(_) => format!("_{out}"),
    };
    if typify_impl::accept_as_ident(&out) {
        out
    } else {
        format!("{out}_")
    }
}

fn classify_gets(
    ops: &mut [(ApiOp, Markers)],
    lists: &GetLists,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if let Some(both) = lists.allow.intersection(&lists.gated).next() {
        bail!("{both} is both read-allowlisted and gated");
    }
    let mut unused: BTreeSet<&String> = lists.allow.union(&lists.gated).collect();
    for (op, mk) in ops.iter_mut().filter(|(op, _)| op.method == "GET") {
        unused.remove(&op.path);
        let allowed = lists.allow.contains(&op.path);
        if allowed && mk.admin() {
            bail!(
                "GET {} is x-orca-admin in the spec and read-allowlisted",
                op.path
            );
        }
        if allowed && op.internal {
            bail!(
                "GET {} is x-orca-no-tool in the spec and read-allowlisted",
                op.path
            );
        }
        let gated = lists.gated.contains(&op.path);
        if gated && op.internal {
            warnings.push(format!(
                "gated GET {} has no tool (x-orca-no-tool); gate kept",
                op.path
            ));
        }
        op.policy = Policy {
            role: if allowed {
                ToolRole::Read
            } else {
                ToolRole::Admin
            },
            execute_gated: gated,
            data_mutation: false,
            local_only: ::openapi::surface::Reach::Mesh,
        };
    }
    if let Some(path) = unused.first() {
        bail!("read allowlist / gated list name a path with no GET: {path}");
    }
    Ok(())
}

fn apply_renames(ops: &mut [(ApiOp, Markers)], renames: &BTreeMap<String, String>) -> Result<()> {
    let mut unused: BTreeSet<&String> = renames.keys().collect();
    for (op, _) in ops.iter_mut() {
        if let Some(to) = renames.get(&op.tool) {
            unused.remove(&op.tool);
            op.tool = to.clone();
        }
    }
    if let Some(from) = unused.first() {
        bail!("rename `{from}` matches no operation");
    }
    Ok(())
}

fn resolve<'a>(components: &'a OpenApiDoc, v: &'a OpenApiDoc) -> Result<&'a OpenApiDoc> {
    let Some(r) = v.get("$ref").and_then(OpenApiDoc::as_str) else {
        return Ok(v);
    };
    r.strip_prefix("#/components/")
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(section, name)| components.get(section)?.get(name))
        .with_context(|| format!("unresolved $ref {r}"))
}

fn op_params(item: &OpenApiDoc, op: &OpenApiDoc, components: &OpenApiDoc) -> Result<Vec<Param>> {
    let mut by_key: BTreeMap<(String, String), &OpenApiDoc> = BTreeMap::new();
    for list in [item.get("parameters"), op.get("parameters")] {
        for p in list.and_then(OpenApiDoc::as_array).into_iter().flatten() {
            let p = resolve(components, p)?;
            let name = p
                .get("name")
                .and_then(OpenApiDoc::as_str)
                .context("parameter without a name")?;
            let location = p.get("in").and_then(OpenApiDoc::as_str).unwrap_or_default();
            by_key.insert((name.to_owned(), location.to_owned()), p);
        }
    }
    let mut names = BTreeSet::new();
    let mut out = Vec::with_capacity(by_key.len());
    for ((wire, location), p) in by_key {
        let location = match location.as_str() {
            "path" => ParamIn::Path,
            "query" => ParamIn::Query,
            "header" => ParamIn::Header,
            other => bail!("parameter `{wire}`: unsupported location `{other}`"),
        };
        let name = progenitor_ident(&wire);
        if !names.insert(name.clone()) {
            bail!("parameters collide on argument name `{name}`");
        }
        out.push(Param {
            wire: (name != wire).then_some(wire),
            name,
            required: location == ParamIn::Path
                || p.get("required")
                    .and_then(OpenApiDoc::as_bool)
                    .unwrap_or(false),
            location,
            schema: p
                .get("schema")
                .cloned()
                .unwrap_or_else(|| OpenApiDoc::Object(Map::new())),
        });
    }
    Ok(out)
}

fn body_media(content: &Map<String, OpenApiDoc>) -> Option<(&String, &OpenApiDoc)> {
    let pick = |want: &dyn Fn(&str) -> bool| content.iter().find(|(ct, _)| want(ct));
    pick(&|ct| {
        ct == "application/json" || ct.starts_with("application/json;") || ct.ends_with("+json")
    })
    .or_else(|| pick(&|ct| ct == "application/x-www-form-urlencoded"))
    .or_else(|| pick(&|ct| ct.starts_with("text/")))
}

type ParamsWithBody = (Vec<Param>, Option<OpBody>);

fn with_body(
    mut params: Vec<Param>,
    op: &OpenApiDoc,
    components: &OpenApiDoc,
) -> Result<Option<ParamsWithBody>> {
    let Some(body) = op.get("requestBody") else {
        return Ok(Some((params, None)));
    };
    let body = resolve(components, body)?;
    let Some(content) = body
        .get("content")
        .and_then(OpenApiDoc::as_object)
        .filter(|c| !c.is_empty())
    else {
        return Ok(Some((params, None)));
    };
    let Some((content_type, media)) = body_media(content) else {
        return Ok(None);
    };
    if params.iter().any(|p| p.name == BODY_PARAM) {
        bail!("a parameter named `{BODY_PARAM}` collides with the request body");
    }
    params.push(Param {
        name: BODY_PARAM.to_owned(),
        location: ParamIn::Body,
        wire: None,
        required: body
            .get("required")
            .and_then(OpenApiDoc::as_bool)
            .unwrap_or(false),
        schema: media
            .get("schema")
            .cloned()
            .unwrap_or_else(|| OpenApiDoc::Object(Map::new())),
    });
    Ok(Some((
        params,
        Some(OpBody {
            schema: OpenApiDoc::Object(Map::new()),
            content_type: content_type.clone(),
            param: Some(BODY_PARAM.to_owned()),
        }),
    )))
}

fn success_content<'a>(
    op: &'a OpenApiDoc,
    components: &'a OpenApiDoc,
) -> Result<Option<&'a Map<String, OpenApiDoc>>> {
    let Some((_, response)) = op
        .get("responses")
        .and_then(OpenApiDoc::as_object)
        .and_then(|r| r.iter().find(|(code, _)| code.starts_with('2')))
    else {
        return Ok(None);
    };
    Ok(resolve(components, response)?
        .get("content")
        .and_then(OpenApiDoc::as_object)
        .filter(|c| !c.is_empty()))
}

fn json_media(content: &Map<String, OpenApiDoc>) -> Option<&OpenApiDoc> {
    content
        .iter()
        .find(|(ct, _)| *ct == "application/json" || ct.starts_with("application/json;"))
        .map(|(_, media)| media)
}

fn response_kinds(spec: &OpenApiDoc) -> Result<BTreeMap<(String, String), ResponseKind>> {
    let components = spec.get("components").unwrap_or(&OpenApiDoc::Null);
    let mut out = BTreeMap::new();
    for (path, item) in spec
        .get("paths")
        .and_then(OpenApiDoc::as_object)
        .into_iter()
        .flatten()
    {
        for method in METHODS {
            let Some(op) = item.get(*method) else {
                continue;
            };
            let Some(content) = success_content(op, components)? else {
                continue;
            };
            if json_media(content).is_some() {
                continue;
            }
            let kind = content
                .keys()
                .find(|ct| !is_text(ct))
                .map_or(ResponseKind::Text, |ct| ResponseKind::Binary {
                    content_type: ct.clone(),
                });
            out.insert((method.to_ascii_uppercase(), path.clone()), kind);
        }
    }
    Ok(out)
}

fn is_text(content_type: &str) -> bool {
    let ct = content_type.split(';').next().unwrap_or_default().trim();
    ct.starts_with("text/")
        || ct.ends_with("+json")
        || ct.ends_with("+xml")
        || matches!(
            ct,
            "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/javascript"
        )
}

fn output_schema(op: &OpenApiDoc, components: &OpenApiDoc) -> Result<Option<OpenApiDoc>> {
    Ok(success_content(op, components)?
        .and_then(json_media)
        .and_then(|media| media.get("schema").cloned()))
}

fn schema_defs(ops: &[ApiOp], components: &OpenApiDoc) -> Result<Map<String, OpenApiDoc>> {
    let roots: Vec<&OpenApiDoc> = ops
        .iter()
        .flat_map(|op| {
            op.params
                .iter()
                .map(|p| &p.schema)
                .chain(op.output.iter().map(|o| &o.schema))
        })
        .collect();
    let root = serde_json::to_value(roots).context("collect op schemas")?;
    let schemas = components.get("schemas");
    Ok(crate::prune::closure(&root, components)?
        .into_iter()
        .filter(|(section, _)| section == "schemas")
        .filter_map(|(_, name)| {
            let def = schemas?.get(&name)?.clone();
            Some((name, def))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> String {
        json!({
            "openapi": "3.0.3",
            "info": {"title": "t", "version": "1"},
            "paths": {
                "/nodes/{node}/qemu": {
                    "get": {
                        "operationId": "listVMs",
                        "parameters": [
                            {"name": "node", "in": "path", "required": true, "schema": {"type": "string"}},
                            {"name": "full-list", "in": "query", "schema": {"type": "boolean"}},
                            {"name": "type", "in": "query", "required": true, "schema": {"type": "string"}}
                        ],
                        "responses": {"200": {"description": "ok", "content": {"application/json": {
                            "schema": {"type": "array", "items": {"$ref": "#/components/schemas/Vm"}}
                        }}}}
                    },
                    "post": {
                        "operationId": "create-vm",
                        "x-orca-user-callable": true,
                        "parameters": [{"name": "node", "in": "path", "required": true, "schema": {"type": "string"}}],
                        "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/NewVm"}}}},
                        "responses": {"200": {"description": "ok"}}
                    }
                },
                "/secrets": {
                    "get": {
                        "operationId": "secrets",
                        "x-orca-no-tool": true,
                        "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"type": "object"}}}}}
                    }
                },
                "/files": {
                    "get": {
                        "operationId": "download",
                        "responses": {"200": {"description": "ok", "content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}}}}
                    }
                },
                "/version": {
                    "get": {
                        "operationId": "get",
                        "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"type": "object"}}}}}
                    }
                }
            },
            "components": {"schemas": {
                "Vm": {"type": "object", "properties": {"cpu": {"$ref": "#/components/schemas/Cpu"}}},
                "Cpu": {"type": "number"},
                "NewVm": {"type": "object", "properties": {"name": {"type": "string"}}},
                "Unused": {"type": "string"}
            }}
        })
        .to_string()
    }

    fn table(lists: Option<&GetLists>) -> ApiSurface {
        build(&spec(), "pve", &Options::default(), lists).unwrap().0
    }

    #[test]
    fn names_params_and_wire_follow_progenitor() {
        let t = table(None);
        let names: Vec<_> = t.ops.iter().map(|o| o.tool.as_str()).collect();
        assert_eq!(
            names,
            [
                "pve.create_vm",
                "pve.download",
                "pve.get",
                "pve.list_v_ms",
                "pve.secrets"
            ]
        );
        assert_eq!(
            t.find("pve.download").unwrap().response,
            ResponseKind::Binary {
                content_type: "application/octet-stream".into()
            }
        );
        assert_eq!(t.find("pve.get").unwrap().response, ResponseKind::Json);
        let list = t.find("pve.list_v_ms").unwrap();
        let p: Vec<_> = list
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.wire.as_deref(), p.required))
            .collect();
        assert_eq!(
            p,
            [
                ("full_list", Some("full-list"), false),
                ("node", None, true),
                ("type_", Some("type"), true)
            ]
        );
        let create = t.find("pve.create_vm").unwrap();
        assert_eq!(create.params[1].name, "body");
        assert_eq!(create.params[1].location, ParamIn::Body);
        assert_eq!(create.body.as_ref().unwrap().param.as_deref(), Some("body"));
    }

    #[test]
    fn defs_are_the_ref_closure() {
        let keys: Vec<_> = table(None).defs.keys().cloned().collect();
        assert_eq!(keys, ["Cpu", "NewVm", "Vm"]);
    }

    #[test]
    fn policies_follow_markers_and_verb_shape() {
        let t = table(None);
        let create = &t.find("pve.create_vm").unwrap().policy;
        assert_eq!(create.role, ToolRole::Admin);
        assert!(create.execute_gated && create.data_mutation);
        let list = &t.find("pve.list_v_ms").unwrap().policy;
        assert_eq!(list.role, ToolRole::Admin);
        assert!(list.execute_gated && !list.data_mutation);
        let get = &t.find("pve.get").unwrap().policy;
        assert_eq!(get.role, ToolRole::Read);
        assert!(!get.execute_gated);
        assert!(t.find("pve.secrets").unwrap().internal);
    }

    #[test]
    fn get_lists_classify_every_get() {
        let lists = GetLists {
            allow: parse_list("# c\n/nodes/{node}/qemu\n"),
            gated: parse_list("/secrets\n"),
        };
        let (t, warnings) = build(&spec(), "pve", &Options::default(), Some(&lists)).unwrap();
        let list = &t.find("pve.list_v_ms").unwrap().policy;
        assert_eq!((list.role.as_str(), list.execute_gated), ("read", false));
        let version = &t.find("pve.get").unwrap().policy;
        assert_eq!(
            (version.role.as_str(), version.execute_gated),
            ("admin", false)
        );
        let secrets = &t.find("pve.secrets").unwrap().policy;
        assert_eq!(
            (secrets.role.as_str(), secrets.execute_gated),
            ("admin", true)
        );
        assert!(warnings.iter().any(|w| w.contains("gate kept")));
    }

    #[test]
    fn get_list_conflicts_fail() {
        let both = GetLists {
            allow: parse_list("/version"),
            gated: parse_list("/version"),
        };
        assert!(build(&spec(), "pve", &Options::default(), Some(&both)).is_err());
        let unused = GetLists {
            allow: parse_list("/nope"),
            gated: BTreeSet::new(),
        };
        assert!(build(&spec(), "pve", &Options::default(), Some(&unused)).is_err());
        let hidden = GetLists {
            allow: parse_list("/secrets"),
            gated: BTreeSet::new(),
        };
        assert!(build(&spec(), "pve", &Options::default(), Some(&hidden)).is_err());
    }

    #[test]
    fn renames_apply_and_unknown_renames_fail() {
        let mut opts = Options::default();
        opts.renames.insert("list_v_ms".into(), "list_vms".into());
        let t = build(&spec(), "pve", &opts, None).unwrap().0;
        assert!(t.find("pve.list_vms").is_some());
        opts.renames.insert("missing".into(), "x".into());
        assert!(build(&spec(), "pve", &opts, None).is_err());
    }

    fn one_path(item: &OpenApiDoc) -> Result<ApiSurface> {
        let spec = json!({
            "openapi": "3.0.3",
            "info": {"title": "t", "version": "1"},
            "paths": {"/x": item}
        });
        build(&spec.to_string(), "s", &Options::default(), None).map(|(t, _)| t)
    }

    #[test]
    fn colliding_argument_names_fail() {
        let item = json!({"get": {
            "operationId": "x",
            "parameters": [
                {"name": "foo-bar", "in": "query", "schema": {"type": "string"}},
                {"name": "foo_bar", "in": "query", "schema": {"type": "string"}}
            ],
            "responses": {"204": {"description": "ok"}}
        }});
        assert!(one_path(&item).is_err());
    }

    #[test]
    fn body_prefers_json_skips_multipart_and_keeps_optional() {
        let op = |content: OpenApiDoc, required: bool| {
            json!({"post": {
                "operationId": "x",
                "requestBody": {"required": required, "content": content},
                "responses": {"204": {"description": "ok"}}
            }})
        };
        let t = one_path(&op(
            json!({
                "text/plain": {"schema": {"type": "string"}},
                "application/json": {"schema": {"type": "object"}}
            }),
            false,
        ))
        .unwrap();
        let x = t.find("s.x").unwrap();
        assert_eq!(x.body.as_ref().unwrap().content_type, "application/json");
        assert!(!x.params[0].required);
        let t = one_path(&op(
            json!({"multipart/form-data": {"schema": {"type": "object"}}}),
            true,
        ))
        .unwrap();
        assert!(t.ops.is_empty());
    }

    #[test]
    fn text_responses_are_kept_as_text() {
        let t = one_path(&json!({"get": {
            "operationId": "x",
            "responses": {"200": {"description": "ok", "content": {"text/plain": {"schema": {"type": "string"}}}}}
        }}))
        .unwrap();
        assert_eq!(t.find("s.x").unwrap().response, ResponseKind::Text);
    }

    #[test]
    fn write_round_trips_compact_json() {
        let dir = std::env::temp_dir().join(format!("surface-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = super::super::write(&table(None), &dir).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains('\n'));
        assert_eq!(ApiSurface::parse(&text).unwrap(), table(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
