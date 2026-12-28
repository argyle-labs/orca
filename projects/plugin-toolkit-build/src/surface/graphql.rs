use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use graphql_parser::query::{Definition, OperationDefinition};

use derive_support::plugin_struct::{DeriveCoverage, derive_coverage};

use crate::surface::common::{
    GENERATED_HEADER, Marker, Markers, ToolPolicy, collect_doc, derive_list, has_serde_crate_attr,
    push_jsonschema_anchor, tool_policy,
};

fn scalar_primitive(ident: &str) -> Option<&'static str> {
    Some(match ident {
        "Boolean" => "bool",
        "Float" => "f64",
        "Int" => "i64",
        "ID" | "String" => "String",
        _ => return None,
    })
}

const VERSION_SCALARS: &[&str] = &["BigInt", "DateTime", "JSON", "Port", "PrefixedID", "URL"];

const PRIMITIVES: &[&str] = &[
    "bool", "String", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
];

struct Op {
    module: String,
    marker: String,
    is_mutation: bool,
    var_fields: Vec<(String, String)>,
}

pub fn generate(out_dir: &Path, queries_dir: &Path, plugin_name: &str) -> Result<()> {
    let modules_path = out_dir.join("modules.rs");
    let src = std::fs::read_to_string(&modules_path)
        .with_context(|| format!("read {}", modules_path.display()))?;
    let mut file: syn::File = syn::parse_file(&src).context("parse generated modules.rs")?;

    let markers = operation_markers(queries_dir)?;

    let version =
        newest_version(&file).context("no `v<version>` module in generated modules.rs")?;
    let qualifier = format!("crate::generated::{version}");

    let gen_items = generated_items_mut(&mut file, &version)
        .context("no `generated` module inside the version module")?;

    let mut ops = Vec::new();
    let mut anchored = 0usize;
    let mut excluded = 0usize;
    for item in gen_items.iter_mut() {
        let syn::Item::Mod(m) = item else { continue };
        let Some((_, items)) = m.content.as_mut() else {
            continue;
        };
        let module = m.ident.to_string();
        let Some((marker, is_mutation)) =
            op_meta(items).with_context(|| format!("surface[{plugin_name}]: `{module}`"))?
        else {
            continue;
        };
        if markers.get(&marker).is_some_and(|m| m.no_tool()) {
            excluded += 1;
            continue;
        }
        let mod_qualifier = format!("{qualifier}::{module}");
        let Some(var_fields) = variables_fields(items, &qualifier, &mod_qualifier) else {
            crate::cargo_out::warning(format_args!(
                "surface[{plugin_name}]: skipped `{module}` — unrenderable Variables shape"
            ))?;
            continue;
        };
        anchored += anchor_module(items);
        ops.push(Op {
            module,
            marker,
            is_mutation,
            var_fields,
        });
    }

    std::fs::write(&modules_path, prettyplease::unparse(&file))
        .with_context(|| format!("rewrite {}", modules_path.display()))?;

    let exception_hits = ops
        .iter()
        .filter(|o| {
            markers
                .get(&o.marker)
                .is_some_and(|m| tool_policy(o.is_mutation, *m).data_mutation)
        })
        .count();
    let surface = emit_surface(&ops, &qualifier, plugin_name, &markers);
    let surface_path = out_dir.join(format!("{plugin_name}_surface.rs"));
    std::fs::write(&surface_path, surface)
        .with_context(|| format!("write {}", surface_path.display()))?;

    crate::cargo_out::warning(format_args!(
        "surface[{plugin_name}]: {} tool(s) emitted from {version}, \
         JsonSchema anchored on {anchored} type(s), {exception_hits} can_mutate opt-in(s), \
         {excluded} excluded",
        ops.len()
    ))?;
    Ok(())
}

pub(crate) fn operation_markers(queries_dir: &Path) -> Result<HashMap<String, Markers>> {
    let mut out = HashMap::new();
    let mut seen: HashMap<String, std::path::PathBuf> = HashMap::new();
    let rd = std::fs::read_dir(queries_dir)
        .with_context(|| format!("read queries dir {}", queries_dir.display()))?;
    for entry in rd {
        let p = entry
            .with_context(|| format!("read entry in {}", queries_dir.display()))?
            .path();
        if p.extension().and_then(|e| e.to_str()) != Some("graphql") {
            continue;
        }
        crate::cargo_out::rerun_if_changed(&p)?;
        let text = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
        let names = document_operation_names(&text).with_context(|| format!("{}", p.display()))?;
        for name in &names {
            if let Some(prev) = seen.insert(name.clone(), p.clone()) {
                bail!(
                    "operation `{name}` declared in both {} and {}",
                    prev.display(),
                    p.display()
                );
            }
        }
        let m = file_markers(&text).with_context(|| format!("{}", p.display()))?;
        if m == Markers::default() {
            continue;
        }
        match names.as_slice() {
            [name] => {
                out.insert(name.clone(), m);
            }
            [] => bail!(
                "{}: @orca marker on a file with no named operation",
                p.display()
            ),
            _ => bail!(
                "{}: @orca marker on a file with {} operations; split it",
                p.display(),
                names.len()
            ),
        }
    }
    Ok(out)
}

fn document_operation_names(text: &str) -> Result<Vec<String>> {
    let doc =
        graphql_parser::parse_query::<&str>(text).map_err(|e| anyhow::anyhow!("parse: {e}"))?;
    let mut names = Vec::new();
    for d in &doc.definitions {
        let Definition::Operation(o) = d else {
            continue;
        };
        match op_name(o) {
            Some(n) => names.push(n.to_owned()),
            None => bail!("anonymous operation"),
        }
    }
    Ok(names)
}

fn file_markers(text: &str) -> Result<Markers> {
    let mut m = Markers::default();
    let mut in_block = false;
    for l in text.lines() {
        let line_in_block = in_block;
        let is_comment = l.trim_start().starts_with('#');
        if (in_block || !is_comment) && l.replace("\\\"\"\"", "").matches("\"\"\"").count() % 2 == 1
        {
            in_block = !in_block;
        }
        if line_in_block {
            continue;
        }
        let Some(rest) = l.trim().strip_prefix('#') else {
            continue;
        };
        let t = rest.trim_start_matches('#').trim().to_ascii_lowercase();
        let Some(name) = t.strip_prefix("@orca:") else {
            continue;
        };
        match name.split_whitespace().next().unwrap_or("") {
            "user-callable" => m = m.with(Marker::UserCallable),
            "admin" => m = m.with(Marker::Admin),
            "no-tool" => m = m.with(Marker::NoTool),
            "data-mutation" => m = m.with(Marker::DataMutation),
            _ => {}
        }
    }
    if in_block {
        bail!("unterminated block string");
    }
    Ok(m)
}

fn newest_version(file: &syn::File) -> Option<String> {
    file.items
        .iter()
        .filter_map(|it| {
            let syn::Item::Mod(m) = it else { return None };
            let id = m.ident.to_string();
            id.strip_prefix('v')
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                .then_some(id)
        })
        .max()
}

fn generated_items_mut<'a>(
    file: &'a mut syn::File,
    version: &str,
) -> Option<&'a mut Vec<syn::Item>> {
    let ver_items = file
        .items
        .iter_mut()
        .find_map(|it| module_items(it, version))?;
    ver_items
        .iter_mut()
        .find_map(|it| module_items(it, "generated"))
}

fn module_items<'a>(item: &'a mut syn::Item, name: &str) -> Option<&'a mut Vec<syn::Item>> {
    let syn::Item::Mod(m) = item else {
        return None;
    };
    if m.ident != name {
        return None;
    }
    m.content.as_mut().map(|(_, i)| i)
}

fn op_meta(items: &[syn::Item]) -> Result<Option<(String, bool)>> {
    let Some(marker) = const_str_value(items, "OPERATION_NAME") else {
        return Ok(None);
    };
    let query = const_str_value(items, "QUERY")
        .with_context(|| format!("operation `{marker}` has no QUERY document"))?;
    let is_mutation = classify(&query, &marker)?;
    Ok(Some((marker, is_mutation)))
}

fn classify(doc: &str, name: &str) -> Result<bool> {
    let parsed = graphql_parser::parse_query::<&str>(doc)
        .map_err(|e| anyhow::anyhow!("parse operation `{name}`: {e}"))?;
    let ops: Vec<&OperationDefinition<'_, &str>> = parsed
        .definitions
        .iter()
        .filter_map(|d| match d {
            Definition::Operation(o) => Some(o),
            Definition::Fragment(_) => None,
        })
        .collect();
    let named: Vec<_> = ops.iter().filter(|o| op_name(o) == Some(name)).collect();
    let op = match (named.as_slice(), ops.as_slice()) {
        ([one], _) => **one,
        ([], [only]) => *only,
        _ => bail!("operation `{name}` is missing or ambiguous in its document"),
    };
    match op {
        OperationDefinition::SelectionSet(_) | OperationDefinition::Query(_) => Ok(false),
        OperationDefinition::Mutation(_) => Ok(true),
        OperationDefinition::Subscription(_) => {
            bail!("operation `{name}` is a subscription; not supported")
        }
    }
}

const fn op_name<'a>(o: &OperationDefinition<'a, &'a str>) -> Option<&'a str> {
    match o {
        OperationDefinition::SelectionSet(_) => None,
        OperationDefinition::Query(q) => q.name,
        OperationDefinition::Mutation(m) => m.name,
        OperationDefinition::Subscription(s) => s.name,
    }
}

fn const_str_value(items: &[syn::Item], name: &str) -> Option<String> {
    items.iter().find_map(|it| {
        if let syn::Item::Const(c) = it
            && c.ident == name
            && let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &*c.expr
        {
            Some(s.value())
        } else {
            None
        }
    })
}

fn variables_fields(
    items: &[syn::Item],
    version_qualifier: &str,
    mod_qualifier: &str,
) -> Option<Vec<(String, String)>> {
    let vars = items.iter().find_map(|it| {
        if let syn::Item::Struct(s) = it
            && s.ident == "Variables"
        {
            Some(s)
        } else {
            None
        }
    })?;
    match &vars.fields {
        syn::Fields::Unit => Some(vec![]),
        syn::Fields::Named(named) => {
            let mut out = Vec::new();
            for f in &named.named {
                let name = f.ident.as_ref()?.to_string();
                let rendered = render_type(&f.ty, version_qualifier, mod_qualifier)?;
                out.push((name, rendered));
            }
            Some(out)
        }
        syn::Fields::Unnamed(_) => None,
    }
}

fn render_type(ty: &syn::Type, version_qualifier: &str, mod_qualifier: &str) -> Option<String> {
    let syn::Type::Path(p) = ty else { return None };
    if p.qself.is_some() || p.path.segments.len() != 1 {
        return None;
    }
    let seg = p.path.segments.first()?;
    if !matches!(seg.arguments, syn::PathArguments::None) {
        return None;
    }
    let ident = seg.ident.to_string();
    if PRIMITIVES.contains(&ident.as_str()) {
        return Some(ident);
    }
    if let Some(prim) = scalar_primitive(&ident) {
        return Some(prim.to_owned());
    }
    if VERSION_SCALARS.contains(&ident.as_str()) {
        return Some(format!("{version_qualifier}::{ident}"));
    }
    Some(format!("{mod_qualifier}::{ident}"))
}

fn anchor_module(items: &mut [syn::Item]) -> usize {
    let mut n = 0;
    for it in items.iter_mut() {
        let attrs = if let syn::Item::Struct(s) = it {
            &mut s.attrs
        } else if let syn::Item::Enum(e) = it {
            &mut e.attrs
        } else {
            continue;
        };
        if has_serde_crate_attr(attrs) {
            on_orca_struct(attrs);
            members_docs_to_descriptions(it);
        } else if !derive_list(attrs).iter().any(|d| d == "JsonSchema") {
            push_jsonschema_anchor(attrs);
        }
        n += 1;
    }
    n
}

fn on_orca_struct(attrs: &mut Vec<syn::Attribute>) {
    let derived = derive_list(attrs);
    let description = take_doc(attrs);
    let mut rename_all = None;
    for a in attrs
        .iter_mut()
        .filter(|a| a.path().is_ident("serde") || a.path().is_ident("schemars"))
    {
        take_meta(a, "crate");
        if a.path().is_ident("serde") {
            rename_all = take_meta(a, "rename_all").or(rename_all);
        }
    }
    for a in attrs.iter_mut().filter(|a| a.path().is_ident("derive")) {
        let Ok(paths) = a.parse_args_with(
            syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
        ) else {
            continue;
        };
        let kept = paths.into_iter().filter(|p| {
            p.segments
                .last()
                .is_none_or(|s| derive_coverage(&s.ident.to_string()).is_none())
        });
        *a = syn::parse_quote!(#[derive( #( #kept ),* )]);
    }
    attrs.retain(|a| {
        !(a.path().is_ident("derive")
            || a.path().is_ident("serde")
            || a.path().is_ident("schemars"))
            || a.meta.require_list().is_ok_and(|l| !l.tokens.is_empty())
    });
    let args = orca_struct_args(&derived, rename_all, description);
    attrs.insert(
        0,
        syn::parse_quote!(
            #[::plugin_toolkit::prelude::orca_struct( #( #args, )* crate = ::plugin_toolkit)]
        ),
    );
}

fn orca_struct_args(
    derived: &[String],
    rename_all: Option<syn::Expr>,
    description: Option<String>,
) -> Vec<proc_macro2::TokenStream> {
    let has = |name: &str| derived.iter().any(|d| d == name);
    let mut flags: Vec<&str> = Vec::new();
    if rename_all.is_none() {
        flags.push("verbatim");
    }
    if !has("Clone") {
        flags.push("no_clone");
    }
    if !has("Debug") {
        flags.push("no_debug");
    }
    for name in derived {
        if let Some(DeriveCoverage::Flag(flag)) = derive_coverage(name)
            && !flags.contains(&flag)
            && !(flag == "partial_eq" && has("Eq"))
        {
            flags.push(flag);
        }
    }
    let mut args: Vec<proc_macro2::TokenStream> = flags
        .into_iter()
        .map(|f| {
            let ident = syn::Ident::new(f, proc_macro2::Span::call_site());
            quote::quote!(#ident)
        })
        .collect();
    args.extend(rename_all.map(|case| quote::quote!(rename_all = #case)));
    args.extend(description.map(|text| quote::quote!(description = #text)));
    args
}

fn take_meta(attr: &mut syn::Attribute, key: &str) -> Option<syn::Expr> {
    let metas = attr
        .parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
        .ok()?;
    let taken = metas.iter().find(|m| m.path().is_ident(key)).cloned()?;
    let path = attr.path().clone();
    let kept = metas.into_iter().filter(|m| !m.path().is_ident(key));
    *attr = syn::parse_quote!(#[#path( #( #kept ),* )]);
    match taken {
        syn::Meta::NameValue(nv) => Some(nv.value),
        syn::Meta::Path(_) | syn::Meta::List(_) => None,
    }
}

fn members_docs_to_descriptions(item: &mut syn::Item) {
    let fields_to_descriptions = |fields: &mut syn::Fields| {
        for f in fields.iter_mut() {
            doc_to_description(&mut f.attrs);
        }
    };
    if let syn::Item::Struct(s) = item {
        fields_to_descriptions(&mut s.fields);
    } else if let syn::Item::Enum(e) = item {
        for v in &mut e.variants {
            doc_to_description(&mut v.attrs);
            fields_to_descriptions(&mut v.fields);
        }
    }
}

fn take_doc(attrs: &mut Vec<syn::Attribute>) -> Option<String> {
    let text = collect_doc(attrs)
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned();
    attrs.retain(|a| !(a.path().is_ident("doc") && matches!(a.meta, syn::Meta::NameValue(_))));
    (!text.is_empty()).then_some(text)
}

fn doc_to_description(attrs: &mut Vec<syn::Attribute>) {
    if let Some(text) = take_doc(attrs) {
        attrs.push(syn::parse_quote!(#[orca(description = #text)]));
    }
}

fn emit_surface(
    ops: &[Op],
    qualifier: &str,
    plugin_name: &str,
    markers: &HashMap<String, Markers>,
) -> String {
    let mut s = String::from(GENERATED_HEADER);
    for op in ops {
        let m = markers.get(&op.marker).copied().unwrap_or_default();
        s.push_str(&emit_one(op, qualifier, plugin_name, m));
        s.push('\n');
    }
    s
}

fn emit_one(op: &Op, qualifier: &str, plugin_name: &str, markers: Markers) -> String {
    let Op {
        module,
        marker,
        is_mutation,
        var_fields,
    } = op;
    let args_ident = format!(
        "SurfaceArgs{}",
        heck::ToUpperCamelCase::to_upper_camel_case(module.as_str())
    );
    let mod_path = format!("{qualifier}::{module}");
    let marker_path = format!("{qualifier}::{marker}");

    let mut fields = format!(
        "    #[schemars(description = \"Registered endpoint name (from `{plugin_name}.list`); used when no explicit `from`.\")]\n    \
         pub endpoint: Option<String>,\n    \
         #[schemars(description = \"Explicit base-URL override (wins over `endpoint`); pair with `api_key`.\")]\n    \
         pub from: Option<String>,\n    \
         #[schemars(description = \"Explicit API key for the `from` override.\")]\n    \
         pub api_key: Option<String>,\n    \
         #[schemars(description = \"Accept self-signed TLS for the `from` override.\")]\n    \
         pub insecure: Option<bool>,\n"
    );
    for (name, ty) in var_fields {
        _ = writeln!(fields, "    pub {name}: {ty},");
    }

    let vars_expr = if var_fields.is_empty() {
        format!("{mod_path}::Variables")
    } else {
        let inits = var_fields
            .iter()
            .map(|(name, _)| format!("{name}: args.{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{mod_path}::Variables {{ {inits} }}")
    };

    let ToolPolicy {
        role,
        data_mutation,
    } = tool_policy(*is_mutation, markers);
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
    let kind = if *is_mutation { "mutation" } else { "query" };
    let description = format!("Auto-generated from the `{marker}` GraphQL {kind}.");
    let id = derive_support::derived_tool_id(&format!("{plugin_name}.{module}"));

    format!(
        "#[::plugin_toolkit::prelude::orca_struct(verbatim, no_clone, no_debug, crate = ::plugin_toolkit)]\n\
         pub struct {args_ident} {{\n{fields}}}\n\n\
         #[orca_tool(id = \"{id}\", domain = \"{plugin_name}\", verb = \"{module}\", cli = \"skip\"{role}{data_mutation}, description = {description:?})]\n\
         async fn surface_{module}(args: {args_ident}, _ctx: &ToolCtx) -> Result<{mod_path}::ResponseData> {{\n    \
         let client = crate::tools::surface_client(args.endpoint, args.from, args.api_key, args.insecure).await?;\n    \
         let vars = {vars_expr};\n    \
         client\n        \
         .query::<{marker_path}>(vars)\n        \
         .await\n        \
         .map_err(|e| anyhow!(\"{plugin_name}.{module}: {{e}}\"))\n}}\n",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::ToTokens as _;

    #[test]
    fn marker_detected_various_spellings() {
        let uc = |t: &str| file_markers(t).unwrap().user_callable();
        assert!(uc("# @orca:user-callable\nmutation X { y }"));
        assert!(uc("#   @Orca:User-Callable  (safe idempotent)\n"));
        assert!(uc("mutation X { y }\n#@orca:user-callable"));
        assert!(!uc("mutation X { y }"));
        assert!(!uc("# just a normal comment"));
    }

    #[test]
    fn file_markers_reads_each_marker() {
        let m =
            file_markers("# @orca:admin\n# @orca:no-tool\n## @orca:data-mutation\nquery X { y }")
                .unwrap();
        assert_eq!(
            m,
            Markers::default()
                .with(Marker::Admin)
                .with(Marker::NoTool)
                .with(Marker::DataMutation)
        );
        assert_eq!(
            file_markers("# @orca:administrator").unwrap(),
            Markers::default()
        );
    }

    #[test]
    fn markers_ignored_inside_block_strings() {
        let text =
            "query X(\n  $a: String = \"\"\"\n# @orca:no-tool\n\"\"\"\n) { x }\n# @orca:admin\n";
        let m = file_markers(text).unwrap();
        assert!(m.admin());
        assert!(!m.no_tool());
    }

    #[test]
    fn comment_triple_quote_does_not_open_block() {
        let m = file_markers("# \"\"\"\n# @orca:admin\nquery X { x }").unwrap();
        assert!(m.admin());
    }

    #[test]
    fn unterminated_block_string_is_error() {
        assert!(file_markers("query X(\n  $a: String = \"\"\"\n# @orca:admin\n").is_err());
    }

    #[test]
    fn document_operation_names_from_ast() {
        let names = document_operation_names(
            "# mutation Fake { x }\nquery A { a }\nmutation B { b }\nfragment F on T { x }",
        )
        .unwrap();
        assert_eq!(names, vec!["A", "B"]);
        assert!(document_operation_names("{ anon }").is_err());
        assert!(document_operation_names("query {").is_err());
    }

    #[test]
    fn scalar_primitive_maps_known_rejects_unknown() {
        assert_eq!(scalar_primitive("Boolean"), Some("bool"));
        assert_eq!(scalar_primitive("Float"), Some("f64"));
        assert_eq!(scalar_primitive("Int"), Some("i64"));
        assert_eq!(scalar_primitive("ID"), Some("String"));
        assert_eq!(scalar_primitive("String"), Some("String"));
        assert_eq!(scalar_primitive("MyInput"), None);
    }

    fn ty(s: &str) -> syn::Type {
        syn::parse_str(s).unwrap()
    }

    #[test]
    fn render_type_primitive_scalar_and_input_object() {
        assert_eq!(render_type(&ty("i64"), "v", "q::m").as_deref(), Some("i64"));
        assert_eq!(
            render_type(&ty("bool"), "v", "q::m").as_deref(),
            Some("bool")
        );
        assert_eq!(render_type(&ty("Int"), "v", "q::m").as_deref(), Some("i64"));
        assert_eq!(
            render_type(&ty("ID"), "v", "q::m").as_deref(),
            Some("String")
        );
        assert_eq!(
            render_type(&ty("AddPluginInput"), "v", "q::m").as_deref(),
            Some("q::m::AddPluginInput")
        );
        assert_eq!(
            render_type(&ty("PrefixedID"), "v", "q::m").as_deref(),
            Some("v::PrefixedID")
        );
        assert_eq!(
            render_type(&ty("Port"), "v", "q::m").as_deref(),
            Some("v::Port")
        );
        assert_eq!(
            render_type(&ty("JSON"), "v", "q::m").as_deref(),
            Some("v::JSON")
        );
        assert_eq!(
            render_type(&ty("URL"), "v", "q::m").as_deref(),
            Some("v::URL")
        );
    }

    #[test]
    fn render_type_rejects_generics_refs_and_multiseg() {
        assert_eq!(render_type(&ty("Option<String>"), "v", "q::m"), None);
        assert_eq!(render_type(&ty("Vec<i64>"), "v", "q::m"), None);
        assert_eq!(render_type(&ty("&str"), "v", "q::m"), None);
        assert_eq!(render_type(&ty("std::string::String"), "v", "q::m"), None);
    }

    fn items(src: &str) -> Vec<syn::Item> {
        syn::parse_str::<syn::File>(src).unwrap().items
    }

    #[test]
    fn const_str_value_reads_str_const_only() {
        let its = items("pub const OPERATION_NAME: &str = \"AddPlugin\";\npub const N: i32 = 3;");
        assert_eq!(
            const_str_value(&its, "OPERATION_NAME").as_deref(),
            Some("AddPlugin")
        );
        assert_eq!(const_str_value(&its, "N"), None);
        assert_eq!(const_str_value(&its, "MISSING"), None);
    }

    fn meta(name: &str, query: &str) -> Result<Option<(String, bool)>> {
        op_meta(&items(&format!(
            "pub const OPERATION_NAME: &str = {name:?};\npub const QUERY: &str = {query:?};"
        )))
    }

    #[test]
    fn op_meta_classifies_query_vs_mutation() {
        assert_eq!(
            meta("AddPlugin", "  mutation AddPlugin { x }").unwrap(),
            Some(("AddPlugin".into(), true))
        );
        assert_eq!(
            meta("Status", "query Status { x }").unwrap(),
            Some(("Status".into(), false))
        );
        assert_eq!(meta("Anon", "{ x }").unwrap(), Some(("Anon".into(), false)));
        assert!(op_meta(&items("pub const OPERATION_NAME: &str = \"Bare\";")).is_err());
        assert_eq!(op_meta(&items("pub struct Foo;")).unwrap(), None);
    }

    #[test]
    fn op_meta_commented_mutation_is_mutation() {
        let got = meta(
            "InstallPlugin",
            "# installs a plugin\n# query-looking comment\nmutation InstallPlugin($u: String!) { installPlugin(url: $u) }",
        )
        .unwrap();
        assert_eq!(got, Some(("InstallPlugin".into(), true)));
        let o = op("install_plugin", "InstallPlugin", true, vec![]);
        let out = emit_one(&o, "crate::generated::v1", "unraid", Markers::default());
        assert!(out.contains("role = \"admin\""));
        assert!(!out.contains("data_mutation"));
    }

    #[test]
    fn op_meta_picks_named_operation_among_many() {
        let doc = "query A { a }\nmutation B { b }\nfragment F on T { x }";
        assert_eq!(meta("B", doc).unwrap(), Some(("B".into(), true)));
        assert_eq!(meta("A", doc).unwrap(), Some(("A".into(), false)));
        assert!(meta("C", doc).is_err());
    }

    #[test]
    fn op_meta_parse_failure_and_subscription_error() {
        assert!(meta("X", "mutation X { ").is_err());
        assert!(meta("X", "not graphql at all").is_err());
        assert!(meta("S", "subscription S { s }").is_err());
    }

    #[test]
    fn variables_fields_unit_named_and_unrenderable() {
        assert_eq!(
            variables_fields(&items("pub struct Variables;"), "v", "q::m"),
            Some(vec![])
        );
        let named =
            items("pub struct Variables { pub id: String, pub count: Int, pub input: MyInput }");
        assert_eq!(
            variables_fields(&named, "v", "q::m"),
            Some(vec![
                ("id".into(), "String".into()),
                ("count".into(), "i64".into()),
                ("input".into(), "q::m::MyInput".into()),
            ])
        );
        assert_eq!(
            variables_fields(
                &items("pub struct Variables { pub x: Option<String> }"),
                "v",
                "q::m"
            ),
            None
        );
        assert_eq!(
            variables_fields(&items("pub struct Variables(String);"), "v", "q::m"),
            None
        );
        assert_eq!(
            variables_fields(&items("pub struct Other;"), "v", "q::m"),
            None
        );
    }

    #[test]
    fn newest_version_picks_lexicographic_max() {
        let f: syn::File =
            syn::parse_str("mod v1_0_0 {}\nmod v7_3_1 {}\nmod v2_0_0 {}\nmod helpers {}").unwrap();
        assert_eq!(newest_version(&f).as_deref(), Some("v7_3_1"));

        let none: syn::File = syn::parse_str("mod helpers {}\nmod vx {}").unwrap();
        assert_eq!(newest_version(&none), None);
    }

    #[test]
    fn generated_items_mut_finds_nested_generated() {
        let mut f: syn::File =
            syn::parse_str("mod v1_0_0 { mod generated { struct A; } }").unwrap();
        let got = generated_items_mut(&mut f, "v1_0_0");
        assert!(got.is_some());
        assert_eq!(got.unwrap().len(), 1);

        let mut f2: syn::File = syn::parse_str("mod v1_0_0 { mod other { struct A; } }").unwrap();
        assert!(generated_items_mut(&mut f2, "v1_0_0").is_none());
    }

    #[test]
    fn anchor_module_puts_serde_types_on_orca_struct() {
        let mut its = items(
            "#[derive(::plugin_toolkit::serde::Serialize)]\n#[serde(crate = \"x\")]\npub struct V { pub a: String }",
        );
        let n = anchor_module(&mut its);
        assert_eq!(n, 1);
        let Some(syn::Item::Struct(first)) = its.first() else {
            panic!("expected a struct");
        };
        let attrs = &first.attrs;
        let first_attr = attrs.first().map(|a| a.to_token_stream().to_string());
        assert_eq!(
            first_attr.as_deref(),
            Some(
                "# [:: plugin_toolkit :: prelude :: orca_struct (verbatim , no_clone , no_debug , crate = :: plugin_toolkit)]"
            )
        );
        assert!(derive_list(attrs).is_empty());
        assert!(!has_serde_crate_attr(attrs));

        let mut combined = items(
            "#[derive(::plugin_toolkit::serde::Deserialize)]\n#[serde(crate = \"x\", rename_all = \"camelCase\")]\npub struct C { pub a_b: String }",
        );
        anchor_module(&mut combined);
        let Some(syn::Item::Struct(c)) = combined.first() else {
            panic!("expected a struct");
        };
        let kept: Vec<String> = c
            .attrs
            .iter()
            .map(|a| a.to_token_stream().to_string())
            .collect();
        assert_eq!(
            kept.first().map(String::as_str),
            Some(
                "# [:: plugin_toolkit :: prelude :: orca_struct (no_clone , no_debug , rename_all = \"camelCase\" , crate = :: plugin_toolkit)]"
            ),
            "{kept:?}"
        );
        assert!(!kept.iter().any(|a| a.contains("serde")), "{kept:?}");
        assert!(!has_serde_crate_attr(&c.attrs), "{kept:?}");

        let mut documented = items(
            "/// A response.\n#[derive(::plugin_toolkit::serde::Deserialize)]\n#[serde(crate = \"x\")]\npub enum D {\n    /// First.\n    /// Second line.\n    A { /// Inner.\n    b: String },\n}",
        );
        anchor_module(&mut documented);
        let Some(syn::Item::Enum(d)) = documented.first() else {
            panic!("expected an enum");
        };
        let rendered = d.to_token_stream().to_string();
        assert!(!rendered.contains("# [doc"), "{rendered}");
        assert!(
            rendered.contains("description = \"A response.\" , crate"),
            "{rendered}"
        );
        assert!(
            rendered.contains("# [orca (description = \"First.\\nSecond line.\")]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("# [orca (description = \"Inner.\")]"),
            "{rendered}"
        );

        let mut hand = items("pub enum E { A, B }");
        anchor_module(&mut hand);
        let Some(syn::Item::Enum(first_enum)) = hand.first() else {
            panic!("expected an enum");
        };
        let hattrs = &first_enum.attrs;
        let hderives = derive_list(hattrs);
        assert!(hderives.iter().any(|d| d == "JsonSchema"));
        assert!(!hderives.iter().any(|d| d == "Serialize"));
    }

    #[test]
    fn anchor_module_folds_covered_derives_into_flags() {
        let mut derived = items(
            "#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::plugin_toolkit::serde::Serialize, Copy)]\n#[serde(crate = \"x\")]\npub enum F { A }",
        );
        anchor_module(&mut derived);
        let Some(syn::Item::Enum(f)) = derived.first() else {
            panic!("expected an enum");
        };
        let fattrs: Vec<String> = f
            .attrs
            .iter()
            .map(|a| a.to_token_stream().to_string())
            .collect();
        assert_eq!(
            fattrs,
            vec![
                "# [:: plugin_toolkit :: prelude :: orca_struct (verbatim , eq , hash , ord , copy , crate = :: plugin_toolkit)]"
                    .to_owned()
            ]
        );
    }

    fn op(module: &str, marker: &str, is_mutation: bool, vars: Vec<(&str, &str)>) -> Op {
        Op {
            module: module.into(),
            marker: marker.into(),
            is_mutation,
            var_fields: vars
                .into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect(),
        }
    }

    #[test]
    fn emit_one_query_no_role_no_mutation() {
        let o = op("array_status", "ArrayStatus", false, vec![]);
        let out = emit_one(&o, "crate::generated::v1", "unraid", Markers::default());
        assert!(out.contains("verb = \"array_status\""));
        assert!(!out.contains("data_mutation = true"));
        assert!(!out.contains("role ="));
        assert!(out.contains("crate::generated::v1::array_status::Variables;"));
        assert!(out.contains("Auto-generated from the `ArrayStatus` GraphQL query"));
        assert!(out.starts_with(
            "#[::plugin_toolkit::prelude::orca_struct(verbatim, no_clone, no_debug, crate = ::plugin_toolkit)]\npub struct SurfaceArgsArrayStatus {"
        ));
        assert!(!out.contains("#[derive("));
    }

    #[test]
    fn emit_one_mutation_admin_by_default() {
        let o = op(
            "restart_array",
            "RestartArray",
            true,
            vec![("force", "bool")],
        );
        let out = emit_one(&o, "crate::generated::v1", "unraid", Markers::default());
        assert!(!out.contains("data_mutation"));
        assert!(out.contains("role = \"admin\""));
        assert!(out.contains("pub force: bool,"));
        assert!(out.contains("Variables { force: args.force }"));
    }

    fn authorize(caller: &str, can_mutate: bool, policy: ToolPolicy) -> bool {
        let ToolPolicy {
            role,
            data_mutation: dm,
        } = policy;
        let role = if role.is_empty() { "any" } else { role };
        dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new(caller, can_mutate),
            dispatch::tool_roles::ToolRequirement::new(role, dm),
        )
    }

    #[test]
    fn emit_one_mutation_user_callable_stays_admin() {
        let o = op("add_plugin", "AddPlugin", true, vec![]);
        let m = Markers::default().with(Marker::UserCallable);
        let out = emit_one(&o, "crate::generated::v1", "unraid", m);
        assert!(out.contains("data_mutation = true"));
        assert!(out.contains("role = \"admin\""));
        assert!(!out.contains("role = \"read\""));
        assert!(!authorize("read", false, tool_policy(true, m)));
        assert!(authorize("read", true, tool_policy(true, m)));
        assert!(authorize("admin", false, tool_policy(true, m)));
    }

    #[test]
    fn mutations_never_below_admin() {
        for user_callable in [false, true] {
            for admin in [false, true] {
                for data_mutation in [false, true] {
                    let m = [
                        (user_callable, Marker::UserCallable),
                        (admin, Marker::Admin),
                        (data_mutation, Marker::DataMutation),
                    ]
                    .into_iter()
                    .filter(|(on, _)| *on)
                    .fold(Markers::default(), |set, (_, marker)| set.with(marker));
                    assert_eq!(tool_policy(true, m).role, "admin");
                    assert!(!authorize("read", false, tool_policy(true, m)));
                }
            }
        }
        assert!(!authorize(
            "read",
            true,
            tool_policy(true, Markers::default())
        ));
    }

    #[test]
    fn emit_one_mutation_data_mutation_marker_opts_in() {
        let o = op("add_share", "AddShare", true, vec![]);
        let m = Markers::default().with(Marker::DataMutation);
        let out = emit_one(&o, "crate::generated::v1", "unraid", m);
        assert!(out.contains("data_mutation = true"));
        assert!(out.contains("role = \"admin\""));
    }

    #[test]
    fn emit_one_admin_marker_is_absolute() {
        let admin = Markers::default().with(Marker::Admin);
        let q = op("api_keys", "ApiKeys", false, vec![]);
        let out = emit_one(&q, "crate::generated::v1", "unraid", admin);
        assert!(out.contains("role = \"admin\""));
        assert!(!out.contains("data_mutation"));
        assert!(!authorize("read", true, tool_policy(false, admin)));

        let all = Markers::default()
            .with(Marker::Admin)
            .with(Marker::UserCallable)
            .with(Marker::DataMutation);
        let m = op("add_plugin", "AddPlugin", true, vec![]);
        let out = emit_one(&m, "crate::generated::v1", "unraid", all);
        assert!(out.contains("role = \"admin\""));
        assert!(!out.contains("data_mutation"));
        assert!(!authorize("read", true, tool_policy(true, all)));
    }

    #[test]
    fn emit_surface_prepends_header_and_all_ops() {
        let ops = vec![op("a", "A", false, vec![]), op("b", "B", true, vec![])];
        let out = emit_surface(&ops, "crate::generated::v1", "demo", &HashMap::new());
        assert!(out.starts_with(GENERATED_HEADER));
        assert!(out.contains("verb = \"a\""));
        assert!(out.contains("verb = \"b\""));
    }

    #[test]
    fn every_generated_tool_carries_its_derived_id() {
        let ops = vec![op("a", "A", false, vec![]), op("b", "B", true, vec![])];
        let out = emit_surface(&ops, "crate::generated::v1", "demo", &HashMap::new());
        assert_eq!(out.matches("#[orca_tool(id = \"").count(), ops.len());
        for tool in ["demo.a", "demo.b"] {
            let id = derive_support::derived_tool_id(tool);
            assert_eq!(out.matches(&format!("id = \"{id}\"")).count(), 1, "{tool}");
        }
    }

    fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gql_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn markers_of(files: &[(&str, &str)]) -> Result<HashMap<String, Markers>> {
        let dir = scratch_dir("m");
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
        let got = operation_markers(&dir);
        std::fs::remove_dir_all(&dir).ok();
        got
    }

    #[test]
    fn operation_markers_reads_marked_files() {
        let set = markers_of(&[
            (
                "marked.graphql",
                "# @orca:user-callable\nmutation AddPlugin { addPlugin }",
            ),
            ("plain.graphql", "mutation RemovePlugin { removePlugin }"),
            (
                "hidden.graphql",
                "# @orca:no-tool\nquery Secrets { secrets }",
            ),
            ("ignore.txt", "# @orca:admin\nmutation Nope { x }"),
        ])
        .unwrap();
        assert!(set["AddPlugin"].user_callable());
        assert!(set["Secrets"].no_tool());
        assert!(!set.contains_key("RemovePlugin"));
        assert!(!set.contains_key("Nope"));
    }

    #[test]
    fn operation_markers_refuses_marker_on_multi_op_file() {
        let err = markers_of(&[(
            "two.graphql",
            "# @orca:admin\nquery A { a }\nmutation B { b }",
        )]);
        assert!(err.is_err());
        assert!(markers_of(&[("two.graphql", "query A { a }\nmutation B { b }")]).is_ok());
    }

    #[test]
    fn operation_markers_refuses_marker_without_operation() {
        assert!(markers_of(&[("frag.graphql", "# @orca:admin\nfragment F on T { x }")]).is_err());
    }

    #[test]
    fn operation_markers_refuses_duplicate_operation_names() {
        assert!(
            markers_of(&[
                ("a.graphql", "query Dup { a }"),
                ("b.graphql", "query Dup { b }"),
            ])
            .is_err()
        );
    }

    #[test]
    fn operation_markers_missing_dir_is_error() {
        assert!(operation_markers(&scratch_dir("x").join("nope")).is_err());
    }
}
