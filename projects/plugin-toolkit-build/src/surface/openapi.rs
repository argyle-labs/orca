use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use utils::json::OpenApiDoc;

use anyhow::{Context, Result, bail};
use quote::ToTokens;

use crate::surface::common::{
    GENERATED_HEADER, Marker, Markers, ToolPolicy, collect_doc, first_generic, is_ident,
    option_inner, push_jsonschema_anchor, tool_policy,
};

/// Spec filename suffixes scanned for `x-orca-*` markers.
const SPEC_SUFFIXES: &[&str] = &[".openapi.json", ".openapi.yaml", ".openapi.yml"];

/// A generated `impl Client` method paired to its spec operation.
struct Method {
    ident: String,
    http: String,
    path: String,
    params: Vec<Param>,
    /// The `T` inside `ResponseValue<T>`, as source text with `types::` paths
    /// rewritten to `crate::generated::types::`. `None` for `()` / unit.
    ret: Option<String>,
    /// Bare `types::*` idents referenced by params + return — closure seeds.
    type_seeds: Vec<String>,
}

/// A single surfaceable method argument, with its emitted parts precomputed.
struct Param {
    /// Field declaration line inside the args struct (no trailing comma).
    field_decl: String,
    /// Expression passed at the call site, in the method's positional order.
    call_expr: String,
}

pub(crate) type MarkerMap = HashMap<(String, String), Markers>;

pub(crate) fn is_write(http: &str) -> bool {
    http != "GET"
}

pub fn generate(specs_dir: &Path, out_dir: &Path, flavor: &str) -> Result<()> {
    crate::cargo_out::rerun_if_changed(specs_dir)?;
    let gen_path = out_dir.join(format!("{flavor}_codegen.rs"));
    let src = std::fs::read_to_string(&gen_path)
        .with_context(|| format!("read {}", gen_path.display()))?;
    let mut file: syn2::File = syn2::parse_file(&src).context("parse generated codegen")?;

    let markers = operation_markers(specs_dir)?;

    let type_idents = collect_type_idents(&file);
    let methods = collect_methods(&file, &type_idents)?;
    check_marker_usage(&markers, &client_operation_keys(&file), flavor)?;

    let mut matched: Vec<(&Method, Markers)> = Vec::new();
    let mut unit_returns = 0usize;
    let mut excluded = 0usize;
    for m in &methods {
        let mk = markers
            .get(&(m.http.clone(), m.path.clone()))
            .copied()
            .unwrap_or_default();
        if mk.no_tool() {
            excluded += 1;
            continue;
        }
        if m.ret.is_none() {
            unit_returns += 1;
        }
        matched.push((m, mk));
    }

    // Transitive closure of every type the surfaced tools touch, then anchor
    // JsonSchema so the full request/response shape is runtime-introspectable.
    let field_refs = collect_type_field_refs(&file, &type_idents);
    let mut needed: BTreeSet<String> = BTreeSet::new();
    for (m, _) in &matched {
        for seed in &m.type_seeds {
            close_over(seed, &field_refs, &mut needed);
        }
    }
    let anchored = anchor_jsonschema(&mut file, &needed);
    std::fs::write(&gen_path, prettyplease::unparse(&file))
        .with_context(|| format!("rewrite {}", gen_path.display()))?;

    let exception_hits = matched
        .iter()
        .filter(|(m, mk)| tool_policy(is_write(&m.http), *mk).data_mutation)
        .count();
    crate::cargo_out::warning(format_args!(
        "surface[{flavor}]: {} tool(s) emitted ({unit_returns} returning no \
         content), JsonSchema on {anchored}/{} type(s), {exception_hits} can_mutate opt-in(s), {excluded} excluded",
        matched.len(),
        needed.len()
    ))?;

    let surface = emit_surface(&matched, flavor);
    let surface_path = out_dir.join(format!("{flavor}_surface.rs"));
    std::fs::write(&surface_path, surface)
        .with_context(|| format!("write {}", surface_path.display()))?;
    Ok(())
}

/// `(METHOD_UPPER, path)` → markers across the spec file(s) in `specs_dir`.
/// Reads the raw spec value (JSON/YAML) so vendor extensions are seen
/// regardless of 3.1→3.0 lowering.
fn operation_markers(specs_dir: &Path) -> Result<MarkerMap> {
    let mut out = MarkerMap::new();
    let rd = std::fs::read_dir(specs_dir)
        .with_context(|| format!("read specs dir {}", specs_dir.display()))?;
    for entry in rd {
        let p = entry
            .with_context(|| format!("read entry in {}", specs_dir.display()))?
            .path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !SPEC_SUFFIXES.iter().any(|s| name.ends_with(s)) {
            continue;
        }
        let raw = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
        let value: OpenApiDoc = if raw.trim_start().starts_with('{') {
            serde_json::from_str(&raw).with_context(|| format!("parse {name} as JSON"))?
        } else {
            utils::yaml::from_str(&raw).with_context(|| format!("parse {name} as YAML"))?
        };
        markers_from_spec_value(&value, &mut out).with_context(|| name.to_owned())?;
    }
    Ok(out)
}

const SUPPORTED_METHODS: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH"];

fn read_markers(obj: &serde_json::Map<String, OpenApiDoc>, at: &str) -> Result<Markers> {
    let flag = |key: &str| -> Result<bool> {
        match obj.get(key) {
            None => Ok(false),
            Some(OpenApiDoc::Bool(b)) => Ok(*b),
            Some(other) => bail!("{at}: `{key}` must be a boolean, got {other}"),
        }
    };
    let mut markers = Markers::default();
    for (key, marker) in [
        ("x-orca-user-callable", Marker::UserCallable),
        ("x-orca-admin", Marker::Admin),
        ("x-orca-no-tool", Marker::NoTool),
        ("x-orca-data-mutation", Marker::DataMutation),
    ] {
        if flag(key)? {
            markers = markers.with(marker);
        }
    }
    Ok(markers)
}

const fn merge(into: &mut Markers, mk: Markers) {
    *into = into.union(mk);
}

pub(crate) fn markers_from_spec_value(v: &OpenApiDoc, out: &mut MarkerMap) -> Result<()> {
    let Some(paths) = v.get("paths").and_then(|p| p.as_object()) else {
        return Ok(());
    };
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        let path_mk = read_markers(item, path)?;
        let mut ops = 0usize;
        for (method, op) in item {
            let m = method.to_ascii_uppercase();
            let Some(op) = op.as_object() else {
                continue;
            };
            if !SUPPORTED_METHODS.contains(&m.as_str()) {
                if matches!(m.as_str(), "HEAD" | "OPTIONS" | "TRACE")
                    && op.keys().any(|k| k.starts_with("x-orca-"))
                {
                    bail!("{m} {path}: x-orca-* marker on an unsupported method");
                }
                continue;
            }
            ops += 1;
            let mut mk = read_markers(op, &format!("{m} {path}"))?;
            merge(&mut mk, path_mk);
            if mk == Markers::default() {
                continue;
            }
            merge(out.entry((m, path.clone())).or_default(), mk);
        }
        if ops == 0 && path_mk != Markers::default() {
            bail!("{path}: path-level x-orca-* marker but no supported operation");
        }
    }
    Ok(())
}

fn sends_request(doc: &str) -> Option<(String, String)> {
    const PREFIX: &str = "Sends a `";
    doc.match_indices(PREFIX).find_map(|(at, _)| {
        let rest = doc.get(at + PREFIX.len()..)?;
        let (method, rest) = rest.split_once('`')?;
        if !SUPPORTED_METHODS.contains(&method) {
            return None;
        }
        let (path, _) = rest.strip_prefix(" request to `")?.split_once('`')?;
        (!path.is_empty()).then(|| (method.to_owned(), path.to_owned()))
    })
}

fn client_operation_keys(file: &syn2::File) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for item in &file.items {
        let syn2::Item::Impl(imp) = item else {
            continue;
        };
        for ii in &imp.items {
            let syn2::ImplItem::Fn(f) = ii else { continue };
            if let Some(key) = sends_request(&collect_doc(&f.attrs)) {
                out.insert(key);
            }
        }
    }
    out
}

pub(crate) fn check_marker_usage(
    markers: &MarkerMap,
    generated: &BTreeSet<(String, String)>,
    flavor: &str,
) -> Result<()> {
    let mut unmatched = Vec::new();
    for ((m, p), mk) in markers {
        if generated.contains(&(m.clone(), p.clone())) {
            continue;
        }
        if mk.admin() || mk.no_tool() {
            unmatched.push(format!("{m} {p}"));
        } else {
            crate::cargo_out::warning(format_args!(
                "surface[{flavor}]: opt-in marker on `{m} {p}` matches no generated method"
            ))?;
        }
    }
    if !unmatched.is_empty() {
        unmatched.sort();
        bail!(
            "surface[{flavor}]: x-orca-admin/x-orca-no-tool marker(s) match no generated method: {}",
            unmatched.join(", ")
        );
    }
    Ok(())
}

/// Walk every `impl Client` block and turn each surfaceable `pub async fn` into
/// a [`Method`]. A method using an arg/return shape the emitter can't render is
/// dropped (returns `None` from [`method_from_fn`]).
fn collect_methods(file: &syn2::File, locals: &BTreeSet<String>) -> Result<Vec<Method>> {
    let mut out = Vec::new();
    let mut total = 0usize;
    let mut drops: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::default();
    for item in &file.items {
        let syn2::Item::Impl(imp) = item else {
            continue;
        };
        let is_client = matches!(&*imp.self_ty, syn2::Type::Path(p)
            if p.path.segments.last().is_some_and(|s| s.ident == "Client"));
        if !is_client {
            continue;
        }
        for ii in &imp.items {
            let syn2::ImplItem::Fn(f) = ii else { continue };
            total += 1;
            match method_from_fn(f, locals) {
                Ok(m) => out.push(m),
                Err(reason) => *drops.entry(reason.into()).or_default() += 1,
            }
        }
    }
    let dropped: usize = drops.values().sum();
    crate::cargo_out::warning(format_args!(
        "surface: paired {}/{total} client methods ({dropped} dropped: {})",
        out.len(),
        drops
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    ))?;
    Ok(out)
}

fn method_from_fn(f: &syn2::ImplItemFn, locals: &BTreeSet<String>) -> Result<Method, &'static str> {
    let doc = collect_doc(&f.attrs);
    let (http, path) = sends_request(&doc).ok_or("no-doc-path")?;

    let mut params = Vec::new();
    let mut seeds = Vec::new();
    for arg in &f.sig.inputs {
        let syn2::FnArg::Typed(pt) = arg else {
            continue;
        };
        let syn2::Pat::Ident(pi) = &*pt.pat else {
            return Err("non-ident-param");
        };
        let name = pi.ident.to_string();
        let (param, mut param_seeds) = classify(&name, &pt.ty, locals).ok_or("param-type")?;
        params.push(param);
        seeds.append(&mut param_seeds);
    }

    let (ret, mut ret_seeds) = return_inner(&f.sig.output, locals).ok_or("return-type")?;
    seeds.append(&mut ret_seeds);
    Ok(Method {
        ident: f.sig.ident.to_string(),
        http,
        path,
        params,
        ret,
        type_seeds: seeds,
    })
}

fn classify(
    name: &str,
    ty: &syn2::Type,
    locals: &BTreeSet<String>,
) -> Option<(Param, Vec<String>)> {
    // `&str` / `&'a str` path param → `String`, passed by ref.
    if let syn2::Type::Reference(r) = ty
        && is_ident(&r.elem, "str")
    {
        return Some((field(name, "String", &format!("&args.{name}")), vec![]));
    }
    // `&Body` typed request body → nested typed field, passed by ref.
    if let syn2::Type::Reference(r) = ty
        && let Some(rendered) = rendered_local_type(&r.elem, locals)
    {
        let mut seeds = Vec::new();
        collect_types_idents_in_ty(&r.elem, &mut seeds);
        return Some((field(name, &rendered, &format!("&args.{name}")), seeds));
    }
    // bare scalar path param (e.g. `vmid: i64`) → same type, by value.
    for scalar in SCALARS {
        if is_ident(ty, scalar) {
            return Some((field(name, scalar, &format!("args.{name}")), vec![]));
        }
    }
    classify_optional(name, option_inner(ty)?, locals)
}

fn classify_optional(
    name: &str,
    inner: &syn2::Type,
    locals: &BTreeSet<String>,
) -> Option<(Param, Vec<String>)> {
    if let syn2::Type::Reference(r) = inner
        && is_ident(&r.elem, "str")
    {
        return Some((
            field(name, "Option<String>", &format!("args.{name}.as_deref()")),
            vec![],
        ));
    }
    if let Some(elem) = slice_or_vec_inner(inner)
        && let Some(elem_ty) = std::iter::once(&"String")
            .chain(SCALARS.iter())
            .find(|t| is_ident(elem, t))
    {
        let call = if let syn2::Type::Reference(r) = inner {
            if matches!(&*r.elem, syn2::Type::Slice(_)) {
                format!("args.{name}.as_deref()")
            } else {
                format!("args.{name}.as_ref()")
            }
        } else {
            format!("args.{name}")
        };
        return Some((
            field(name, &format!("Option<Vec<{elem_ty}>>"), &call),
            vec![],
        ));
    }
    classify_optional_value(name, inner, locals)
}

fn classify_optional_value(
    name: &str,
    inner: &syn2::Type,
    locals: &BTreeSet<String>,
) -> Option<(Param, Vec<String>)> {
    for scalar in SCALARS {
        if is_ident(inner, scalar) {
            return Some((
                field(name, &format!("Option<{scalar}>"), &format!("args.{name}")),
                vec![],
            ));
        }
    }
    for (nz, prim) in NONZERO {
        if is_ident(inner, nz) {
            return Some((
                field(
                    name,
                    &format!("Option<{prim}>"),
                    &format!("args.{name}.and_then(::std::num::{nz}::new)"),
                ),
                vec![],
            ));
        }
    }
    if let syn2::Type::Reference(r) = inner
        && let Some(rendered) = rendered_external_type(&r.elem)
    {
        return Some((
            field(
                name,
                &format!("Option<{rendered}>"),
                &format!("args.{name}.as_ref()"),
            ),
            vec![],
        ));
    }
    if let Some(rendered) = rendered_external_type(inner) {
        return Some((
            field(
                name,
                &format!("Option<{rendered}>"),
                &format!("args.{name}"),
            ),
            vec![],
        ));
    }
    if let Some(rendered) = rendered_local_type(inner, locals) {
        let mut seeds = Vec::new();
        collect_types_idents_in_ty(inner, &mut seeds);
        return Some((
            field(
                name,
                &format!("Option<{rendered}>"),
                &format!("args.{name}"),
            ),
            seeds,
        ));
    }
    None
}

const SCALARS: &[&str] = &["u64", "i64", "u32", "i32", "u16", "f64", "bool"];

/// `NonZero*` wrappers progenitor emits for `minimum: 1` integer params,
/// paired with the primitive the surface exposes to callers.
const NONZERO: &[(&str, &str)] = &[
    ("NonZeroU64", "u64"),
    ("NonZeroU32", "u32"),
    ("NonZeroU16", "u16"),
];

fn field(name: &str, ty: &str, call_expr: &str) -> Param {
    Param {
        field_decl: format!("    pub {name}: {ty},"),
        call_expr: call_expr.to_owned(),
    }
}

const EXTERNAL_TYPES: &[(&str, &str)] = &[("Timestamp", "::plugin_toolkit::time::Timestamp")];

/// Render a known external type by its leaf ident, or `None`.
fn rendered_external_type(ty: &syn2::Type) -> Option<String> {
    let syn2::Type::Path(p) = ty else { return None };
    let last = p.path.segments.last()?.ident.to_string();
    EXTERNAL_TYPES
        .iter()
        .find(|(ident, _)| *ident == last)
        .map(|(_, path)| (*path).to_owned())
}

/// If `ty` is a `types::Foo` path (a locally-defined generated type), render it
/// as `crate::generated::types::Foo`. Rejects non-local / primitive paths.
fn rendered_local_type(ty: &syn2::Type, locals: &BTreeSet<String>) -> Option<String> {
    let syn2::Type::Path(p) = ty else { return None };
    let last = p.path.segments.last()?;
    let starts_types = p.path.segments.first().is_some_and(|s| s.ident == "types");
    if !(starts_types || locals.contains(&last.ident.to_string())) {
        return None;
    }
    Some(rewrite_types_path(&ty.to_token_stream().to_string()))
}

/// Extract `T` from `Result<ResponseValue<T>, Error<...>>`, rewrite `types::`
/// paths, and collect its `types::*` seeds. `None` return means an unsurfaceable
/// output (byte streams, opaque JSON) → skip the method entirely. `Some(None)`
/// return means unit `()`.
fn return_inner(
    output: &syn2::ReturnType,
    locals: &BTreeSet<String>,
) -> Option<(Option<String>, Vec<String>)> {
    let syn2::ReturnType::Type(_, ty) = output else {
        return Some((None, vec![]));
    };
    let result_ok = first_generic(ty, "Result")?;
    let inner = first_generic(result_ok, "ResponseValue")?;
    // Unit response.
    if let syn2::Type::Tuple(t) = inner
        && t.elems.is_empty()
    {
        return Some((None, vec![]));
    }
    if !return_is_surfaceable(inner, locals) {
        return None;
    }
    let mut seeds = Vec::new();
    collect_types_idents_in_ty(inner, &mut seeds);
    let rendered = rewrite_types_path(&inner.to_token_stream().to_string());
    Some((Some(rendered), seeds))
}

/// True if the return type is something we can hand to schemars: a local
/// `types::*`, a `Vec`/`Option` thereof, `String`, or a scalar. Byte streams and
/// opaque `serde_json::Value` are rejected.
fn return_is_surfaceable(ty: &syn2::Type, locals: &BTreeSet<String>) -> bool {
    let syn2::Type::Path(p) = ty else {
        return false;
    };
    let Some(last) = p.path.segments.last() else {
        return false;
    };
    let id = last.ident.to_string();
    let ok_leaf = id == "String"
        || id == "Vec"
        || id == "Option"
        || SCALARS.contains(&id.as_str())
        || p.path.segments.first().is_some_and(|s| s.ident == "types")
        || locals.contains(&id);
    ok_leaf && type_args(last).all(|t| return_is_surfaceable(t, locals))
}

/// Emit the surface source: header + one `#[orca_tool]` block per matched method.
fn emit_surface(matched: &[(&Method, Markers)], flavor: &str) -> String {
    let mut s = String::from(GENERATED_HEADER);
    for (m, mk) in matched {
        s.push_str(&emit_one(m, *mk, flavor));
        s.push('\n');
    }
    s
}

fn emit_one(m: &Method, markers: Markers, flavor: &str) -> String {
    let verb = &m.ident;
    let struct_ident = format!(
        "SurfaceArgs{}",
        heck::ToUpperCamelCase::to_upper_camel_case(verb.as_str())
    );
    let mut fields = String::from("    pub endpoint: String,\n");
    let mut call_args = String::new();
    for p in &m.params {
        fields.push_str(&p.field_decl);
        fields.push('\n');
        call_args.push_str(&p.call_expr);
        call_args.push_str(", ");
    }
    let ret = m.ret.as_deref().unwrap_or("()");

    let ToolPolicy {
        role,
        data_mutation,
    } = tool_policy(is_write(&m.http), markers);
    let role = if role.is_empty() {
        String::new()
    } else {
        format!(", role = \"{role}\"")
    };
    let data_mutation = if data_mutation {
        ", data_mutation = true"
    } else {
        ""
    };
    let description = format!("Auto-generated from `{} {}`.", m.http, m.path);
    let id = derive_support::derived_tool_id(&format!("{flavor}.{verb}"));
    format!(
        "#[derive(Serialize, Deserialize, JsonSchema)]\n\
         pub struct {struct_ident} {{\n{fields}}}\n\n\
         #[orca_tool(id = \"{id}\", domain = \"{flavor}\", verb = \"{verb}\", cli = \"skip\"{role}{data_mutation}, description = {description:?})]\n\
         async fn surface_{verb}(args: {struct_ident}, _ctx: &ToolCtx) -> anyhow::Result<{ret}> {{\n    \
         let client = crate::tools::make_client(&args.endpoint).await?;\n    \
         let out = client.{ident}({call_args}).await.map_err(|e| anyhow::anyhow!(\"{flavor}.{verb}: {{e}}\"))?.into_inner();\n    \
         Ok(out)\n}}\n",
        ident = m.ident,
    )
}

/// All type idents defined under `pub mod types { ... }`.
fn collect_type_idents(file: &syn2::File) -> BTreeSet<String> {
    types_mod_items(file)
        .into_iter()
        .flatten()
        .filter_map(|it| item_field_types(it).map(|(ident, _)| ident))
        .collect()
}

/// For each type ident, the local type idents it references — the adjacency for
/// the closure.
fn collect_type_field_refs(
    file: &syn2::File,
    locals: &BTreeSet<String>,
) -> HashMap<String, Vec<String>> {
    types_mod_items(file)
        .into_iter()
        .flatten()
        .filter_map(|it| {
            let (ident, field_types) = item_field_types(it)?;
            let mut refs = Vec::new();
            for ty in field_types {
                collect_local_idents(ty, locals, &mut refs);
            }
            Some((ident, refs))
        })
        .collect()
}

fn item_field_types(item: &syn2::Item) -> Option<(String, Vec<&syn2::Type>)> {
    if let syn2::Item::Struct(s) = item {
        Some((
            s.ident.to_string(),
            s.fields.iter().map(|f| &f.ty).collect(),
        ))
    } else if let syn2::Item::Enum(e) = item {
        let field_types = e
            .variants
            .iter()
            .flat_map(|v| v.fields.iter())
            .map(|f| &f.ty)
            .collect();
        Some((e.ident.to_string(), field_types))
    } else {
        None
    }
}

fn close_over(seed: &str, refs: &HashMap<String, Vec<String>>, out: &mut BTreeSet<String>) {
    if !out.insert(seed.to_owned()) {
        return;
    }
    if let Some(children) = refs.get(seed) {
        for c in children {
            close_over(c, refs, out);
        }
    }
}

/// Add `#[derive(JsonSchema)] #[schemars(crate=...)]` to every type in `needed`.
fn anchor_jsonschema(file: &mut syn2::File, needed: &BTreeSet<String>) -> usize {
    let mut n = 0;
    if let Some(items) = types_mod_items_mut(file) {
        for it in items {
            let (ident, attrs) = if let syn2::Item::Struct(s) = it {
                (s.ident.to_string(), &mut s.attrs)
            } else if let syn2::Item::Enum(e) = it {
                (e.ident.to_string(), &mut e.attrs)
            } else {
                continue;
            };
            if !needed.contains(&ident) {
                continue;
            }
            push_jsonschema_anchor(attrs);
            n += 1;
        }
    }
    n
}

fn types_mod_items(file: &syn2::File) -> Option<&Vec<syn2::Item>> {
    file.items.iter().find_map(|it| {
        if let syn2::Item::Mod(m) = it
            && m.ident == "types"
        {
            m.content.as_ref().map(|(_, items)| items)
        } else {
            None
        }
    })
}

fn types_mod_items_mut(file: &mut syn2::File) -> Option<&mut Vec<syn2::Item>> {
    file.items.iter_mut().find_map(|it| {
        if let syn2::Item::Mod(m) = it
            && m.ident == "types"
        {
            m.content.as_mut().map(|(_, items)| items)
        } else {
            None
        }
    })
}

/// If `ty` is `&[T]` or `Vec<T>`, return `T`.
fn slice_or_vec_inner(ty: &syn2::Type) -> Option<&syn2::Type> {
    let syn2::Type::Reference(r) = ty else {
        return first_generic(ty, "Vec");
    };
    if let syn2::Type::Slice(s) = &*r.elem {
        Some(&s.elem)
    } else {
        slice_or_vec_inner(&r.elem)
    }
}

fn type_args(seg: &syn2::PathSegment) -> impl Iterator<Item = &syn2::Type> {
    let args = if let syn2::PathArguments::AngleBracketed(a) = &seg.arguments {
        Some(a)
    } else {
        None
    };
    args.into_iter()
        .flat_map(|a| a.args.iter())
        .filter_map(|arg| {
            if let syn2::GenericArgument::Type(t) = arg {
                Some(t)
            } else {
                None
            }
        })
}

fn wrapped_types(ty: &syn2::Type) -> Vec<&syn2::Type> {
    if let syn2::Type::Reference(r) = ty {
        vec![&*r.elem]
    } else if let syn2::Type::Slice(s) = ty {
        vec![&*s.elem]
    } else if let syn2::Type::Tuple(t) = ty {
        t.elems.iter().collect()
    } else {
        Vec::new()
    }
}

/// Collect bare `types::Ident` leaf idents referenced anywhere in `ty`.
fn collect_types_idents_in_ty(ty: &syn2::Type, out: &mut Vec<String>) {
    if let syn2::Type::Path(p) = ty {
        if p.path.segments.first().is_some_and(|s| s.ident == "types")
            && let Some(last) = p.path.segments.last()
        {
            out.push(last.ident.to_string());
        }
        for t in p.path.segments.iter().flat_map(type_args) {
            collect_types_idents_in_ty(t, out);
        }
    }
    for inner in wrapped_types(ty) {
        collect_types_idents_in_ty(inner, out);
    }
}

/// Collect local (defined-in-`types`) idents referenced in `ty` for adjacency.
fn collect_local_idents(ty: &syn2::Type, locals: &BTreeSet<String>, out: &mut Vec<String>) {
    if let syn2::Type::Path(p) = ty
        && let Some(last) = p.path.segments.last()
    {
        let id = last.ident.to_string();
        if locals.contains(&id) {
            out.push(id);
        }
        for t in type_args(last) {
            collect_local_idents(t, locals, out);
        }
    }
    for inner in wrapped_types(ty) {
        collect_local_idents(inner, locals, out);
    }
}

/// Rewrite `types :: ...` occurrences (as `to_token_stream` renders them) to
/// `crate :: generated :: types :: ...` for use in emitted source.
fn rewrite_types_path(s: &str) -> String {
    s.replace("types ::", "crate :: generated :: types ::")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn uc() -> Markers {
        Markers::default().with(Marker::UserCallable)
    }

    #[test]
    fn markers_pick_up_flagged_ops_only() {
        let spec = json!({
            "paths": {
                "/vms": {
                    "get": { "operationId": "list_vms", "x-orca-admin": true },
                    "post": { "operationId": "create_vm", "x-orca-user-callable": true }
                },
                "/vms/{id}": {
                    "delete": { "operationId": "delete_vm", "x-orca-no-tool": true },
                    "put": { "operationId": "update_vm", "x-orca-user-callable": false }
                }
            }
        });
        let mut out = MarkerMap::new();
        markers_from_spec_value(&spec, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[&("POST".to_owned(), "/vms".to_owned())], uc());
        assert!(out[&("GET".to_owned(), "/vms".to_owned())].admin());
        assert!(out[&("DELETE".to_owned(), "/vms/{id}".to_owned())].no_tool());
        assert!(!out.contains_key(&("PUT".to_owned(), "/vms/{id}".to_owned())));
    }

    #[test]
    fn markers_empty_when_no_paths() {
        let mut out = MarkerMap::new();
        markers_from_spec_value(&json!({"openapi": "3.0.0"}), &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn markers_ignore_non_http_and_malformed() {
        let mut out = MarkerMap::new();
        markers_from_spec_value(
            &json!({
                "paths": {
                    "/x": {
                        "summary": "not a method",
                        "parameters": [],
                        "patch": { "x-orca-user-callable": true }
                    },
                    "/y": "not-an-object"
                }
            }),
            &mut out,
        )
        .unwrap();
        assert_eq!(out.len(), 1);
        assert!(out.contains_key(&("PATCH".to_owned(), "/x".to_owned())));
    }

    #[test]
    fn markers_non_boolean_fails_closed() {
        for v in [json!("true"), json!(1), json!(null)] {
            let mut out = MarkerMap::new();
            let spec = json!({"paths": {"/x": {"get": {"x-orca-admin": v}}}});
            assert!(markers_from_spec_value(&spec, &mut out).is_err());
        }
    }

    #[test]
    fn path_level_markers_apply_to_every_operation() {
        let spec = json!({"paths": {"/x": {
            "x-orca-admin": true,
            "get": {},
            "post": {"x-orca-user-callable": true},
            "parameters": []
        }}});
        let mut out = MarkerMap::new();
        markers_from_spec_value(&spec, &mut out).unwrap();
        let get = out[&("GET".to_owned(), "/x".to_owned())];
        let post = out[&("POST".to_owned(), "/x".to_owned())];
        assert!(get.admin());
        assert!(post.admin() && post.user_callable());
        assert_eq!(
            tool_policy(false, get),
            ToolPolicy {
                role: "admin",
                data_mutation: false
            }
        );
        assert_eq!(
            tool_policy(true, post),
            ToolPolicy {
                role: "admin",
                data_mutation: false
            }
        );
    }

    #[test]
    fn path_level_marker_without_operations_fails() {
        let mut out = MarkerMap::new();
        let spec = json!({"paths": {"/x": {"x-orca-no-tool": true, "head": {}}}});
        assert!(markers_from_spec_value(&spec, &mut out).is_err());
    }

    #[test]
    fn marker_on_unsupported_method_fails() {
        for m in ["head", "options", "trace"] {
            let mut out = MarkerMap::new();
            let spec = json!({"paths": {"/x": {"get": {}, m: {"x-orca-admin": true}}}});
            assert!(markers_from_spec_value(&spec, &mut out).is_err(), "{m}");
        }
        let mut out = MarkerMap::new();
        let spec = json!({"paths": {"/x": {"get": {}, "head": {"summary": "s"}}}});
        assert!(markers_from_spec_value(&spec, &mut out).is_ok());
    }

    #[test]
    fn unmatched_admin_or_no_tool_marker_fails() {
        let generated = client_operation_keys(&gen_file());
        for mk in [
            Markers::default().with(Marker::Admin),
            Markers::default().with(Marker::NoTool),
        ] {
            let mut markers = MarkerMap::new();
            markers.insert(("GET".to_owned(), "/vm/{id}".to_owned()), mk);
            assert!(check_marker_usage(&markers, &generated, "prox").is_err());
        }
    }

    #[test]
    fn matched_or_opt_in_only_markers_pass() {
        let generated = client_operation_keys(&gen_file());
        assert!(generated.contains(&("DELETE".to_owned(), "/vms/{id}".to_owned())));
        let mut markers = MarkerMap::new();
        markers.insert(
            ("DELETE".to_owned(), "/vms/{id}".to_owned()),
            Markers::default().with(Marker::NoTool),
        );
        markers.insert(("POST".to_owned(), "/nope".to_owned()), uc());
        assert!(check_marker_usage(&markers, &generated, "prox").is_ok());
    }

    #[test]
    fn markers_merge_across_specs() {
        let mut out = MarkerMap::new();
        markers_from_spec_value(
            &json!({"paths": {"/x": {"post": {"x-orca-user-callable": true}}}}),
            &mut out,
        )
        .unwrap();
        markers_from_spec_value(
            &json!({"paths": {"/x": {"post": {"x-orca-admin": true}}}}),
            &mut out,
        )
        .unwrap();
        let m = out[&("POST".to_owned(), "/x".to_owned())];
        assert!(m.user_callable() && m.admin());
        assert_eq!(
            tool_policy(true, m),
            ToolPolicy {
                role: "admin",
                data_mutation: false
            }
        );
    }

    fn ty(s: &str) -> syn2::Type {
        syn2::parse_str(s).unwrap()
    }

    fn locals() -> BTreeSet<String> {
        ["Vm", "VmConfig", "Node"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    // ── slice_or_vec_inner ──
    #[test]
    fn slice_or_vec_inner_handles_vec_and_slice() {
        assert!(is_ident(
            slice_or_vec_inner(&ty("Vec<String>")).unwrap(),
            "String"
        ));
        assert!(is_ident(
            slice_or_vec_inner(&ty("&[String]")).unwrap(),
            "String"
        ));
        assert!(slice_or_vec_inner(&ty("String")).is_none());
    }

    // ── rewrite_types_path ──
    #[test]
    fn rewrite_types_path_rewrites() {
        assert_eq!(
            rewrite_types_path("types :: Vm"),
            "crate :: generated :: types :: Vm"
        );
        assert_eq!(rewrite_types_path("String"), "String");
    }

    // ── rendered_local_type ──
    #[test]
    fn rendered_local_type_types_prefixed() {
        let out = rendered_local_type(&ty("types::Vm"), &locals()).unwrap();
        assert_eq!(out, "crate :: generated :: types :: Vm");
    }

    #[test]
    fn rendered_local_type_by_local_leaf() {
        let out = rendered_local_type(&ty("Node"), &locals()).unwrap();
        assert!(out.contains("Node"));
    }

    #[test]
    fn rendered_local_type_rejects_foreign() {
        assert!(rendered_local_type(&ty("String"), &locals()).is_none());
        assert!(rendered_local_type(&ty("&str"), &locals()).is_none());
    }

    // ── collect_types_idents_in_ty ──
    #[test]
    fn collect_types_idents_nested() {
        let mut out = Vec::new();
        collect_types_idents_in_ty(&ty("Option<Vec<types::Vm>>"), &mut out);
        assert_eq!(out, vec!["Vm".to_owned()]);
    }

    #[test]
    fn collect_types_idents_none_for_plain() {
        let mut out = Vec::new();
        collect_types_idents_in_ty(&ty("String"), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn collect_types_idents_ref_and_slice() {
        let mut out = Vec::new();
        collect_types_idents_in_ty(&ty("&[types::Node]"), &mut out);
        assert_eq!(out, vec!["Node".to_owned()]);
    }

    // ── collect_local_idents ──
    #[test]
    fn collect_local_idents_finds_locals_only() {
        let mut out = Vec::new();
        collect_local_idents(&ty("Option<Vm>"), &locals(), &mut out);
        assert_eq!(out, vec!["Vm".to_owned()]);
        let mut out2 = Vec::new();
        collect_local_idents(&ty("Option<String>"), &locals(), &mut out2);
        assert!(out2.is_empty());
    }

    // ── classify ──
    #[test]
    fn classify_str_ref_to_string() {
        let (p, seeds) = classify("node", &ty("&str"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub node: String,");
        assert_eq!(p.call_expr, "&args.node");
        assert!(seeds.is_empty());
    }

    #[test]
    fn classify_scalar_by_value() {
        let (p, _) = classify("vmid", &ty("i64"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub vmid: i64,");
        assert_eq!(p.call_expr, "args.vmid");
    }

    #[test]
    fn classify_typed_body_ref() {
        let (p, seeds) = classify("body", &ty("&VmConfig"), &locals()).unwrap();
        // A by-leaf local type renders as the bare leaf ident (see
        // rendered_local_type_by_local_leaf); only `types::`-prefixed paths are
        // rewritten to `crate::generated::types::`.
        assert!(p.field_decl.contains("VmConfig"));
        assert_eq!(p.call_expr, "&args.body");
        // Only `types::`-prefixed idents seed the JsonSchema closure; a bare
        // by-leaf local contributes no seed.
        assert!(seeds.is_empty());
    }

    #[test]
    fn classify_option_str() {
        let (p, _) = classify("q", &ty("Option<&str>"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub q: Option<String>,");
        assert_eq!(p.call_expr, "args.q.as_deref()");
    }

    #[test]
    fn classify_option_slice_string() {
        let (p, _) = classify("ids", &ty("Option<&[String]>"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub ids: Option<Vec<String>>,");
        assert_eq!(p.call_expr, "args.ids.as_deref()");
    }

    #[test]
    fn classify_option_vec_string() {
        let (p, _) = classify("ids", &ty("Option<Vec<String>>"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub ids: Option<Vec<String>>,");
        assert_eq!(p.call_expr, "args.ids");
    }

    #[test]
    fn classify_option_scalar() {
        let (p, _) = classify("n", &ty("Option<u32>"), &locals()).unwrap();
        assert_eq!(p.field_decl, "    pub n: Option<u32>,");
        assert_eq!(p.call_expr, "args.n");
    }

    #[test]
    fn classify_option_enum() {
        let (p, seeds) = classify("kind", &ty("Option<types::Vm>"), &locals()).unwrap();
        assert!(
            p.field_decl
                .contains("Option<crate :: generated :: types :: Vm>")
        );
        assert_eq!(p.call_expr, "args.kind");
        assert_eq!(seeds, vec!["Vm".to_owned()]);
    }

    #[test]
    fn classify_rejects_unsupported() {
        assert!(classify("x", &ty("HashMap<String, String>"), &locals()).is_none());
    }

    /// Regression: an array query with a NUMERIC element type used to return
    /// `None`, and because one unrenderable param drops the whole method, a
    /// single `labels: Option<&Vec<i64>>` filter erased the entire
    /// `repo_list_pull_requests` operation from the gitea surface.
    #[test]
    fn classify_accepts_scalar_array_query_not_just_string() {
        let (p, _) = classify("labels", &ty("Option<&'a ::std::vec::Vec<i64>>"), &locals())
            .expect("numeric array query must be emittable");
        assert!(
            p.field_decl.contains("Option<Vec<i64>>"),
            "element type must be preserved, got {}",
            p.field_decl
        );
        assert_eq!(p.call_expr, "args.labels.as_ref()");
    }

    /// `&Vec<T>` and `&[T]` need DIFFERENT call exprs: a `Vec` does not deref to
    /// itself, so `as_deref()` there produces `Option<&[T]>` and the generated
    /// tool fails to compile. Caught only by building the real gitea surface —
    /// the unit tests alone passed.
    #[test]
    fn classify_array_query_ref_shape_picks_the_right_call() {
        let (vec_ref, _) =
            classify("labels", &ty("Option<&'a ::std::vec::Vec<i64>>"), &locals()).unwrap();
        assert_eq!(vec_ref.call_expr, "args.labels.as_ref()");

        let (slice_ref, _) = classify("names", &ty("Option<&'a [String]>"), &locals()).unwrap();
        assert_eq!(slice_ref.call_expr, "args.names.as_deref()");

        let (owned, _) = classify("ids", &ty("Option<Vec<u64>>"), &locals()).unwrap();
        assert_eq!(owned.call_expr, "args.ids");
    }

    /// Regression: `Option<&Timestamp>` date filters matched no branch, and one
    /// unrenderable param drops the whole method — 24 gitea operations,
    /// including `issue_search_issues`, were lost to `since`/`before`.
    #[test]
    fn classify_accepts_timestamp_date_filter_query() {
        let (p, seeds) = classify(
            "since",
            &ty("Option<&'a ::plugin_toolkit::time::Timestamp>"),
            &locals(),
        )
        .expect("a Timestamp date filter must be emittable");
        assert_eq!(
            p.field_decl.trim(),
            "pub since: Option<::plugin_toolkit::time::Timestamp>,"
        );
        assert_eq!(p.call_expr, "args.since.as_ref()");
        assert!(seeds.is_empty(), "an external type seeds no generated type");
    }

    #[test]
    fn classify_still_accepts_string_array_query() {
        let (p, _) = classify("names", &ty("Option<Vec<String>>"), &locals()).unwrap();
        assert!(p.field_decl.contains("Option<Vec<String>>"));
        assert_eq!(p.call_expr, "args.names");
    }

    /// Regression: progenitor renders `minimum: 1` integers as `NonZero*`,
    /// which matched neither `SCALARS` nor a local `types::` path, so every
    /// paginated operation using it was dropped.
    #[test]
    fn classify_accepts_nonzero_pagination_as_plain_integer() {
        let (p, seeds) =
            classify("page", &ty("Option<::std::num::NonZeroU64>"), &locals()).unwrap();
        assert!(
            p.field_decl.contains("Option<u64>"),
            "callers must pass a plain integer, got {}",
            p.field_decl
        );
        assert_eq!(
            p.call_expr,
            "args.page.and_then(::std::num::NonZeroU64::new)"
        );
        assert!(seeds.is_empty(), "a NonZero param seeds no JsonSchema type");
    }

    #[test]
    fn only_get_is_a_read() {
        assert!(!is_write("GET"));
        for verb in [
            "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "get", "",
        ] {
            assert!(is_write(verb), "{verb:?} must classify as a write");
        }
    }

    // ── return_inner / return_is_surfaceable ──
    fn ret(s: &str) -> syn2::ReturnType {
        syn2::parse_str(s).unwrap()
    }

    #[test]
    fn return_inner_no_output_is_unit() {
        let (r, seeds) = return_inner(&ret(""), &locals()).unwrap();
        assert!(r.is_none());
        assert!(seeds.is_empty());
    }

    #[test]
    fn return_inner_unit_response_value() {
        let (r, _) =
            return_inner(&ret("-> Result<ResponseValue<()>, Error<X>>"), &locals()).unwrap();
        assert!(r.is_none());
    }

    #[test]
    fn return_inner_typed_body() {
        let (r, seeds) = return_inner(
            &ret("-> Result<ResponseValue<types::Vm>, Error<X>>"),
            &locals(),
        )
        .unwrap();
        assert_eq!(r.unwrap(), "crate :: generated :: types :: Vm");
        assert_eq!(seeds, vec!["Vm".to_owned()]);
    }

    #[test]
    fn return_inner_vec_typed() {
        let (r, seeds) = return_inner(
            &ret("-> Result<ResponseValue<Vec<types::Node>>, Error<X>>"),
            &locals(),
        )
        .unwrap();
        assert!(r.unwrap().contains("Vec"));
        assert_eq!(seeds, vec!["Node".to_owned()]);
    }

    #[test]
    fn return_inner_unsurfaceable_rejected() {
        assert!(
            return_inner(
                &ret("-> Result<ResponseValue<serde_json::Value>, Error<X>>"),
                &locals()
            )
            .is_none()
        );
    }

    #[test]
    fn return_inner_not_result_none() {
        assert!(return_inner(&ret("-> u8"), &locals()).is_none());
    }

    #[test]
    fn return_is_surfaceable_scalars_and_locals() {
        assert!(return_is_surfaceable(&ty("String"), &locals()));
        assert!(return_is_surfaceable(&ty("u64"), &locals()));
        assert!(return_is_surfaceable(&ty("Vec<Vm>"), &locals()));
        assert!(return_is_surfaceable(&ty("types::Anything"), &locals()));
        assert!(!return_is_surfaceable(&ty("bytes::Bytes"), &locals()));
        assert!(!return_is_surfaceable(
            &ty("Option<serde_json::Value>"),
            &locals()
        ));
    }

    // ── close_over ──
    #[test]
    fn close_over_walks_adjacency() {
        let mut refs: HashMap<String, Vec<String>> = HashMap::new();
        refs.insert("A".into(), vec!["B".into()]);
        refs.insert("B".into(), vec!["C".into(), "A".into()]);
        let mut out = BTreeSet::new();
        close_over("A", &refs, &mut out);
        assert_eq!(out, ["A", "B", "C"].into_iter().map(String::from).collect());
    }

    // ── file-level: collect_type_idents / field_refs / anchor / methods ──
    const GEN: &str = r"
        pub mod types {
            pub struct Vm { pub config: VmConfig }
            pub struct VmConfig { pub name: String }
            pub enum Kind { A(Node), B }
            pub struct Node { pub id: u64 }
        }
        pub struct Client;
        impl Client {
            /// Sends a `GET` request to `/vms/{id}`
            pub async fn get_vm(&self, id: &str) -> Result<ResponseValue<types::Vm>, Error<X>> { todo!() }
            /// Sends a `POST` request to `/vms`
            pub async fn create_vm(&self, body: &types::VmConfig) -> Result<ResponseValue<types::Vm>, Error<X>> { todo!() }
            /// Sends a `DELETE` request to `/vms/{id}`
            pub async fn delete_vm(&self, id: &str) -> Result<ResponseValue<()>, Error<X>> { todo!() }
            /// no doc path here
            pub async fn mystery(&self) -> Result<ResponseValue<types::Vm>, Error<X>> { todo!() }
        }
    ";

    fn gen_file() -> syn2::File {
        syn2::parse_file(GEN).unwrap()
    }

    #[test]
    fn collect_type_idents_finds_all() {
        let ids = collect_type_idents(&gen_file());
        assert!(ids.contains("Vm"));
        assert!(ids.contains("VmConfig"));
        assert!(ids.contains("Kind"));
        assert!(ids.contains("Node"));
    }

    #[test]
    fn collect_type_field_refs_builds_adjacency() {
        let file = gen_file();
        let ids = collect_type_idents(&file);
        let refs = collect_type_field_refs(&file, &ids);
        assert_eq!(refs["Vm"], vec!["VmConfig".to_owned()]);
        assert!(refs["VmConfig"].is_empty());
        assert_eq!(refs["Kind"], vec!["Node".to_owned()]);
    }

    #[test]
    fn collect_methods_pairs_and_drops() {
        let file = gen_file();
        let ids = collect_type_idents(&file);
        let methods = collect_methods(&file, &ids).unwrap();
        // get_vm, create_vm, delete_vm pair; mystery drops (no doc path).
        let names: Vec<_> = methods.iter().map(|m| m.ident.as_str()).collect();
        assert!(names.contains(&"get_vm"));
        assert!(names.contains(&"create_vm"));
        assert!(names.contains(&"delete_vm"));
        assert!(!names.contains(&"mystery"));
    }

    #[test]
    fn method_from_fn_parses_http_and_params() {
        let file = gen_file();
        let ids = collect_type_idents(&file);
        let m = collect_methods(&file, &ids)
            .unwrap()
            .into_iter()
            .find(|m| m.ident == "create_vm")
            .unwrap();
        assert_eq!(m.http, "POST");
        assert_eq!(m.path, "/vms");
        assert_eq!(m.params.len(), 1);
        assert!(m.ret.as_ref().unwrap().contains("Vm"));
        assert!(m.type_seeds.contains(&"VmConfig".to_owned()));
    }

    #[test]
    fn delete_vm_has_unit_return() {
        let file = gen_file();
        let ids = collect_type_idents(&file);
        let m = collect_methods(&file, &ids)
            .unwrap()
            .into_iter()
            .find(|m| m.ident == "delete_vm")
            .unwrap();
        assert!(m.ret.is_none());
    }

    #[test]
    fn anchor_jsonschema_marks_needed_only() {
        let mut file = gen_file();
        let mut needed = BTreeSet::new();
        needed.insert("Vm".to_owned());
        needed.insert("VmConfig".to_owned());
        let n = anchor_jsonschema(&mut file, &needed);
        assert_eq!(n, 2);
        let src = prettyplease::unparse(&file);
        assert!(src.contains("JsonSchema"));
    }

    #[test]
    fn types_mod_items_absent_returns_none() {
        let file: syn2::File = syn2::parse_file("pub struct X;").unwrap();
        assert!(types_mod_items(&file).is_none());
        assert!(collect_type_idents(&file).is_empty());
    }

    // ── emit_one / emit_surface ──
    fn method(http: &str, path: &str) -> Method {
        Method {
            ident: "do_thing".into(),
            http: http.into(),
            path: path.into(),
            params: vec![Param {
                field_decl: "    pub id: String,".into(),
                call_expr: "&args.id".into(),
            }],
            ret: Some("crate :: generated :: types :: Vm".into()),
            type_seeds: vec![],
        }
    }

    fn authorize(caller: &str, can_mutate: bool, http: &str, m: Markers) -> bool {
        let ToolPolicy {
            role,
            data_mutation: dm,
        } = tool_policy(is_write(http), m);
        let role = if role.is_empty() { "any" } else { role };
        dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new(caller, can_mutate),
            dispatch::tool_roles::ToolRequirement::new(role, dm),
        )
    }

    #[test]
    fn emit_one_read_get_no_mutation() {
        let m = method("GET", "/vms");
        let out = emit_one(&m, Markers::default(), "prox");
        assert!(out.contains("verb = \"do_thing\""));
        assert!(out.contains("domain = \"prox\""));
        assert!(!out.contains("data_mutation"));
        assert!(!out.contains("role ="));
        assert!(out.contains("make_client"));
        assert!(authorize("read", false, "GET", Markers::default()));
    }

    #[test]
    fn emit_one_write_admin() {
        let m = method("POST", "/vms");
        let out = emit_one(&m, Markers::default(), "prox");
        assert!(!out.contains("data_mutation"));
        assert!(out.contains("role = \"admin\""));
        assert!(!authorize("read", true, "POST", Markers::default()));
        assert!(authorize("admin", false, "POST", Markers::default()));
    }

    #[test]
    fn emit_one_write_user_callable_stays_admin() {
        for verb in ["POST", "PUT", "PATCH", "DELETE"] {
            let m = method(verb, "/vms");
            let out = emit_one(&m, uc(), "prox");
            assert!(out.contains("data_mutation = true"));
            assert!(out.contains("role = \"admin\""));
            assert!(!out.contains("role = \"read\""));
            assert!(!authorize("read", false, verb, uc()));
            assert!(authorize("read", true, verb, uc()));
            assert!(authorize("admin", false, verb, uc()));
        }
    }

    #[test]
    fn emit_one_write_data_mutation_marker_opts_in() {
        let dm = Markers::default().with(Marker::DataMutation);
        let out = emit_one(&method("PUT", "/vms"), dm, "prox");
        assert!(out.contains("data_mutation = true"));
        assert!(out.contains("role = \"admin\""));
        assert!(authorize("read", true, "PUT", dm));
    }

    #[test]
    fn user_callable_on_a_read_is_inert() {
        let out = emit_one(&method("GET", "/vms"), uc(), "prox");
        assert!(!out.contains("role ="));
        assert!(!out.contains("data_mutation"));
    }

    #[test]
    fn emit_one_admin_marker_is_absolute() {
        let admin = Markers::default().with(Marker::Admin);
        let out = emit_one(&method("GET", "/secrets"), admin, "prox");
        assert!(out.contains("role = \"admin\""));
        assert!(!authorize("read", true, "GET", admin));
        let all = Markers::default()
            .with(Marker::UserCallable)
            .with(Marker::Admin)
            .with(Marker::DataMutation);
        let out = emit_one(&method("POST", "/vms"), all, "prox");
        assert!(out.contains("role = \"admin\""));
        assert!(!out.contains("data_mutation"));
        assert!(!authorize("read", true, "POST", all));
    }

    #[test]
    fn emit_one_unit_return_defaults() {
        let mut m = method("DELETE", "/vms/{id}");
        m.ret = None;
        let out = emit_one(&m, Markers::default(), "prox");
        assert!(out.contains("anyhow::Result<()>"));
    }

    // #642: a 204 No Content is how a well-behaved API reports a successful
    // DELETE. Dropping those withheld 144 real mutating operations on the gitea
    // spec alone — an absence produced by a predicate, not chosen by anyone.
    #[test]
    fn a_unit_returning_operation_still_becomes_a_tool() {
        let mut del = method("DELETE", "/vms/{id}");
        del.ret = None;
        let get = method("GET", "/vms");
        let matched = vec![(&del, Markers::default()), (&get, Markers::default())];

        let out = emit_surface(&matched, "prox");
        assert_eq!(
            out.matches("#[orca_tool").count(),
            2,
            "the unit-returning delete is surfaced alongside the read"
        );
        assert!(out.contains("role = \"admin\""));
        assert!(out.contains("anyhow::Result<()>"));
    }

    #[test]
    fn emit_surface_has_header_and_blocks() {
        let m1 = method("GET", "/vms");
        let m2 = method("POST", "/vms");
        let matched = vec![(&m1, Markers::default()), (&m2, Markers::default())];
        let out = emit_surface(&matched, "prox");
        assert!(out.starts_with("// @generated"));
        assert_eq!(out.matches("#[orca_tool").count(), 2);
    }

    #[test]
    fn every_generated_tool_carries_its_derived_id() {
        let m1 = method("GET", "/vms");
        let mut m2 = method("POST", "/vms");
        m2.ident = "create_thing".into();
        let matched = vec![(&m1, Markers::default()), (&m2, Markers::default())];
        let out = emit_surface(&matched, "prox");
        assert_eq!(out.matches("#[orca_tool(id = \"").count(), matched.len());
        for m in [&m1, &m2] {
            let id = derive_support::derived_tool_id(&format!("prox.{}", m.ident));
            assert_eq!(
                out.matches(&format!("id = \"{id}\"")).count(),
                1,
                "{}",
                m.ident
            );
        }
    }

    #[test]
    fn operation_markers_reads_dir() {
        let dir = std::env::temp_dir().join(format!("ptb_surface_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec = dir.join("f.openapi.json");
        std::fs::write(
            &spec,
            r#"{"paths":{"/vms":{"post":{"x-orca-user-callable":true}}}}"#,
        )
        .unwrap();
        let ex = operation_markers(&dir).unwrap();
        assert_eq!(ex[&("POST".to_owned(), "/vms".to_owned())], uc());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn operation_markers_missing_dir_fails_closed() {
        assert!(operation_markers(Path::new("/no/such/dir/xyz")).is_err());
    }
}
