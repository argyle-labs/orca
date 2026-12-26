use std::{fs, path::Path};
use utils::json::OpenApiDoc;

use anyhow::{Context, Result};

const SPEC_SUFFIXES: &[&str] = &[".openapi.json", ".openapi.yaml", ".openapi.yml"];

pub(crate) fn parse_spec_value(raw: &str, flavor: &str) -> Result<OpenApiDoc> {
    if raw.trim_start().starts_with('{') {
        serde_json::from_str(raw).with_context(|| format!("parse {flavor} as JSON"))
    } else {
        wire::yaml::from_str(raw).with_context(|| format!("parse {flavor} as YAML"))
    }
}

fn flavor_of(file_name: &str) -> Option<&str> {
    SPEC_SUFFIXES
        .iter()
        .find_map(|suffix| file_name.strip_suffix(suffix))
}

pub fn generate_all(specs_dir: impl AsRef<Path>, plugin_tag: &str) -> Result<()> {
    generate_inner(
        specs_dir.as_ref(),
        plugin_tag,
        &[],
        CodegenOptions::default(),
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CodegenOptions<'a> {
    pub envelope_key: Option<&'a str>,
    pub lenient_booleans: bool,
    pub lenient_numbers: bool,
}

pub fn generate_all_with_options(
    specs_dir: impl AsRef<Path>,
    plugin_tag: &str,
    options: CodegenOptions<'_>,
) -> Result<()> {
    generate_inner(specs_dir.as_ref(), plugin_tag, &[], options)
}

pub fn generate_selected(
    specs_dir: impl AsRef<Path>,
    plugin_tag: &str,
    keep: &[(&str, &[&str])],
) -> Result<()> {
    generate_inner(
        specs_dir.as_ref(),
        plugin_tag,
        keep,
        CodegenOptions::default(),
    )
}

pub fn generate_one(
    spec_path: impl AsRef<Path>,
    flavor: &str,
    plugin_tag: &str,
    keep_paths: &[&str],
) -> Result<()> {
    let out_dir = crate::cargo_out::out_dir("generate_one")?;
    write_one(spec_path.as_ref(), &out_dir, flavor, plugin_tag, keep_paths)
}

pub(crate) fn write_one(
    spec_path: &Path,
    out_dir: &Path,
    flavor: &str,
    plugin_tag: &str,
    keep_paths: &[&str],
) -> Result<()> {
    crate::cargo_out::rerun_if_changed(spec_path)?;
    let raw =
        fs::read_to_string(spec_path).with_context(|| format!("read {}", spec_path.display()))?;
    let keep = (!keep_paths.is_empty()).then_some(keep_paths);
    let content = codegen_one(&raw, flavor, plugin_tag, keep, CodegenOptions::default())?;
    let out = out_dir.join(format!("{flavor}_codegen.rs"));
    fs::write(&out, content).with_context(|| format!("write {}", out.display()))?;
    Ok(())
}

fn generate_inner(
    specs_dir: &Path,
    plugin_tag: &str,
    keep: &[(&str, &[&str])],
    options: CodegenOptions<'_>,
) -> Result<()> {
    let out_dir = crate::cargo_out::out_dir("generate_*")?;
    generate_into(specs_dir, &out_dir, plugin_tag, keep, options)
}

fn generate_into(
    specs_dir: &Path,
    out_dir: &Path,
    plugin_tag: &str,
    keep: &[(&str, &[&str])],
    options: CodegenOptions<'_>,
) -> Result<()> {
    crate::cargo_out::rerun_if_changed(specs_dir)?;

    let mut entries: Vec<_> = fs::read_dir(specs_dir)
        .with_context(|| format!("read {}", specs_dir.display()))?
        .filter_map(std::result::Result::ok)
        .filter(|e| {
            e.path()
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| flavor_of(n).is_some())
        })
        .collect();
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let spec_path = entry.path();
        crate::cargo_out::rerun_if_changed(&spec_path)?;

        let flavor = spec_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(flavor_of)
            .with_context(|| {
                format!(
                    "spec filename must be <flavor>.openapi.{{json,yaml,yml}}: {}",
                    spec_path.display()
                )
            })?;

        let raw = fs::read_to_string(&spec_path)
            .with_context(|| format!("read {}", spec_path.display()))?;
        let keep_paths = keep
            .iter()
            .find(|(f, _)| *f == flavor)
            .map(|(_, paths)| *paths);

        let content = codegen_one(&raw, flavor, plugin_tag, keep_paths, options)?;
        let out = out_dir.join(format!("{flavor}_codegen.rs"));
        fs::write(&out, content).with_context(|| format!("write {}", out.display()))?;
    }
    Ok(())
}

pub(crate) fn codegen_one(
    raw: &str,
    flavor: &str,
    plugin_tag: &str,
    keep_paths: Option<&[&str]>,
    options: CodegenOptions<'_>,
) -> Result<String> {
    let mut value: OpenApiDoc = parse_spec_value(raw, flavor)?;

    if openapi::lower_31::is_31(&value) {
        let lowering = openapi::lower_31::lower_to_30(&mut value)
            .with_context(|| format!("lower 3.1 -> 3.0 for {flavor}"))?;
        lowering.emit_cargo_warnings(
            &format!("{plugin_tag}::{flavor}"),
            &mut std::io::stdout().lock(),
        )?;
    }

    if let Some(paths) = keep_paths {
        let kept = crate::prune::to_paths(&mut value, paths)
            .with_context(|| format!("prune {flavor} to keep-list"))?;
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: pruned to {} path(s), {} schema(s) retained",
            paths.len(),
            kept.len()
        ))?;
    }

    let mut spec: openapiv3::OpenAPI = serde_json::value::from_value(value)
        .with_context(|| format!("parse {flavor} as openapiv3"))?;

    let report = openapi::normalize::for_progenitor(&mut spec);
    report.emit_cargo_warnings(
        &format!("{plugin_tag}::{flavor}"),
        &mut std::io::stdout().lock(),
    )?;

    let tokens = progenitor::Generator::default()
        .generate_tokens(&spec)
        .with_context(|| format!("progenitor codegen for {flavor}"))?;
    let mut ast = syn::parse2(tokens).context("parse generated tokens")?;
    for (st, old, new) in dedupe_struct_fields(&mut ast) {
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: renamed duplicate field {st}.{old} -> {new} (wire key preserved)"
        ))?;
    }
    anchor_serde_derives(&mut ast.items);
    if options.lenient_booleans {
        let n = anchor_lenient_bools(&mut ast.items);
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: anchored lenient bool deserializer on {n} field(s)"
        ))?;
    }
    if options.lenient_numbers {
        let n = anchor_lenient_numbers(&mut ast.items);
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: anchored lenient number deserializer on {n} field(s)"
        ))?;
    }
    let n_time = rewrite_time_types(&mut ast);
    if n_time > 0 {
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: mapped {n_time} chrono/uuid type(s) to ::plugin_toolkit::time::Timestamp / String"
        ))?;
    }
    let src = rewrite_codegen_paths(&prettyplease::unparse(&ast));
    Ok(match options.envelope_key {
        Some(key) => inject_exec_envelope(src, key, plugin_tag, flavor)?,
        None => src,
    })
}

fn rewrite_time_types(file: &mut syn::File) -> usize {
    struct Rewriter {
        count: usize,
    }
    impl syn::visit_mut::VisitMut for Rewriter {
        fn visit_type_mut(&mut self, ty: &mut syn::Type) {
            syn::visit_mut::visit_type_mut(self, ty);
            if let syn::Type::Path(p) = ty
                && p.qself.is_none()
            {
                let head = p.path.segments.first().map(|s| s.ident.to_string());
                let last = p.path.segments.last().map(|s| s.ident.to_string());
                let is = |crate_name: &str, leaves: &[&str]| {
                    head.as_deref() == Some(crate_name)
                        && last.as_deref().is_some_and(|l| leaves.contains(&l))
                };
                if is("chrono", &["DateTime"]) {
                    *ty = syn::parse_quote!(::plugin_toolkit::time::Timestamp);
                    self.count += 1;
                } else if is("chrono", &["NaiveDate", "NaiveDateTime", "NaiveTime"])
                    || is("uuid", &["Uuid"])
                {
                    *ty = syn::parse_quote!(String);
                    self.count += 1;
                }
            }
        }
    }
    let mut r = Rewriter { count: 0 };
    syn::visit_mut::VisitMut::visit_file_mut(&mut r, file);
    r.count
}

fn anchor_lenient_bools(items: &mut [syn::Item]) -> usize {
    anchor_lenient(items, lenient_bool_fn)
}

fn anchor_lenient(items: &mut [syn::Item], pick: fn(&syn::Type) -> Option<&'static str>) -> usize {
    let mut count = 0;
    visit_items(items, &mut |item| {
        let syn::Item::Struct(s) = item else { return };
        for field in &mut s.fields {
            if let Some(with) = pick(&field.ty)
                && !has_deserialize_with(&field.attrs)
            {
                let attr: syn::Attribute = syn::parse_quote!(
                    #[serde(deserialize_with = #with)]
                );
                field.attrs.push(attr);
                count += 1;
            }
        }
    });
    count
}

fn visit_items(items: &mut [syn::Item], visit: &mut impl FnMut(&mut syn::Item)) {
    for item in items.iter_mut() {
        if let syn::Item::Mod(m) = item {
            if let Some((_, inner)) = m.content.as_mut() {
                visit_items(inner, visit);
            }
        } else {
            visit(item);
        }
    }
}

fn lenient_bool_fn(ty: &syn::Type) -> Option<&'static str> {
    if is_ident(ty, "bool") {
        return Some("::plugin_toolkit::serde_ext::bool_lenient");
    }
    if let Some(inner) = option_inner(ty)
        && is_ident(inner, "bool")
    {
        return Some("::plugin_toolkit::serde_ext::opt_bool_lenient");
    }
    None
}

fn anchor_lenient_numbers(items: &mut [syn::Item]) -> usize {
    anchor_lenient(items, lenient_number_fn)
}

fn lenient_number_fn(ty: &syn::Type) -> Option<&'static str> {
    if is_ident(ty, "f64") {
        return Some("::plugin_toolkit::serde_ext::f64_lenient");
    }
    if let Some(inner) = option_inner(ty)
        && is_ident(inner, "f64")
    {
        return Some("::plugin_toolkit::serde_ext::opt_f64_lenient");
    }
    None
}

fn is_ident(ty: &syn::Type, ident: &str) -> bool {
    matches!(ty, syn::Type::Path(p)
        if p.qself.is_none()
            && p.path.segments.last().is_some_and(|s| s.ident == ident
                && matches!(s.arguments, syn::PathArguments::None)))
}

fn option_inner(ty: &syn::Type) -> Option<&syn::Type> {
    let syn::Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != "Option" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| {
        if let syn::GenericArgument::Type(t) = a {
            Some(t)
        } else {
            None
        }
    })
}

fn has_deserialize_with(attrs: &[syn::Attribute]) -> bool {
    use quote::ToTokens;
    attrs.iter().any(|a| {
        a.path().is_ident("serde") && a.to_token_stream().to_string().contains("deserialize_with")
    })
}

fn inject_exec_envelope(
    src: String,
    envelope_key: &str,
    plugin_tag: &str,
    flavor: &str,
) -> Result<String> {
    const EMPTY_IMPL: &str = "impl ClientHooks<()> for &Client {}";
    let override_impl = format!(
        "impl ClientHooks<()> for &Client {{\n    \
         async fn exec(\n        &self,\n        \
         request: ::plugin_toolkit::reqwest::Request,\n        \
         _info: &OperationInfo,\n    ) -> \
         ::plugin_toolkit::reqwest::Result<::plugin_toolkit::reqwest::Response> {{\n        \
         ::plugin_toolkit::api_client::exec_peeling_envelope(self.client(), request, {envelope_key:?}).await\n    }}\n}}"
    );
    if let Some((before, after)) = src.split_once(EMPTY_IMPL) {
        Ok(format!("{before}{override_impl}{after}"))
    } else {
        crate::cargo_out::warning(format_args!(
            "{plugin_tag}::{flavor}: envelope_key requested but the empty \
             `impl ClientHooks<()> for &Client {{}}` was not found in generated output; \
             response bodies will NOT be peeled"
        ))?;
        Ok(src)
    }
}

fn anchor_serde_derives(items: &mut [syn::Item]) {
    visit_items(items, &mut |item| {
        if let syn::Item::Struct(s) = item {
            anchor_attrs(&mut s.attrs);
        } else if let syn::Item::Enum(e) = item {
            anchor_attrs(&mut e.attrs);
        }
    });
}

fn anchor_attrs(attrs: &mut Vec<syn::Attribute>) {
    use quote::ToTokens;
    let derives_serde = attrs
        .iter()
        .any(|a| a.path().is_ident("derive") && a.to_token_stream().to_string().contains("serde"));
    let already_anchored = attrs
        .iter()
        .any(|a| a.path().is_ident("serde") && a.to_token_stream().to_string().contains("crate"));
    if derives_serde && !already_anchored {
        attrs.push(syn::parse_quote!(#[serde(crate = "::plugin_toolkit::serde")]));
    }
}

fn rewrite_codegen_paths(s: &str) -> String {
    const CRATES: &[&str] = &[
        "serde_json",
        "serde",
        "reqwest",
        "progenitor_client",
        "regress",
        "bytes",
        "futures_core",
    ];
    let mut out = s.to_owned();
    for krate in CRATES {
        out = redirect_crate(&out, krate);
    }
    out
}

fn redirect_crate(s: &str, krate: &str) -> String {
    let abs = format!("::{krate}::");
    let bare = format!("{krate}::");
    let target = format!("::plugin_toolkit::{krate}::");
    let sentinel = format!("\u{0}{krate}\u{0}");
    let s = s.replace(&abs, &sentinel);
    let s = s.replace(&bare, &target);
    s.replace(&sentinel, &target)
}

fn dedupe_struct_fields(file: &mut syn::File) -> Vec<(String, String, String)> {
    let mut renames = Vec::new();
    dedupe_items(&mut file.items, &mut renames);
    renames
}

fn dedupe_items(items: &mut [syn::Item], renames: &mut Vec<(String, String, String)>) {
    visit_items(items, &mut |item| {
        if let syn::Item::Struct(s) = item {
            dedupe_struct(s, renames);
        }
    });
}

fn dedupe_struct(s: &mut syn::ItemStruct, renames: &mut Vec<(String, String, String)>) {
    let syn::Fields::Named(named) = &mut s.fields else {
        return;
    };
    let struct_name = s.ident.to_string();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for field in &mut named.named {
        let Some(ident) = field.ident.clone() else {
            continue;
        };
        let base = ident.to_string();
        let count = seen.entry(base.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            continue;
        }
        if !field_has_serde_rename(&field.attrs) {
            field.attrs.push(make_serde_rename(&base));
        }
        let new_name = format!("{base}_{count}");
        field.ident = Some(syn::Ident::new(&new_name, ident.span()));
        renames.push((struct_name.clone(), base, new_name));
    }
}

fn field_has_serde_rename(attrs: &[syn::Attribute]) -> bool {
    use quote::ToTokens;
    attrs
        .iter()
        .any(|a| a.path().is_ident("serde") && a.to_token_stream().to_string().contains("rename"))
}

fn make_serde_rename(wire: &str) -> syn::Attribute {
    let lit = syn::LitStr::new(wire, proc_macro2::Span::call_site());
    syn::parse_quote!(#[serde(rename = #lit)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_time_types_maps_chrono_and_uuid() {
        let mut file: syn::File = syn::parse_quote! {
            struct S {
                a: chrono::DateTime<chrono::Utc>,
                b: Option<chrono::DateTime<chrono::Utc>>,
                c: Vec<uuid::Uuid>,
                d: chrono::NaiveDate,
            }
        };
        let n = rewrite_time_types(&mut file);
        assert_eq!(n, 4);
        let out = prettyplease::unparse(&file);
        assert!(out.contains("::plugin_toolkit::time::Timestamp"));
        assert!(!out.contains("chrono"));
        assert!(!out.contains("uuid"));
    }

    #[test]
    fn rewrite_codegen_paths_leaves_no_chrono_or_uuid_prefix() {
        let out = rewrite_codegen_paths("reqwest::Client bytes::Bytes");
        assert!(out.contains("::plugin_toolkit::reqwest::Client"));
        assert!(out.contains("::plugin_toolkit::bytes::Bytes"));
        assert!(!out.contains("plugin_toolkit::chrono"));
        assert!(!out.contains("plugin_toolkit::uuid"));
    }

    #[test]
    fn flavor_of_strips_each_recognized_suffix() {
        assert_eq!(flavor_of("arr.openapi.json"), Some("arr"));
        assert_eq!(flavor_of("arr.openapi.yaml"), Some("arr"));
        assert_eq!(flavor_of("arr.openapi.yml"), Some("arr"));
        assert_eq!(
            flavor_of("jellyfin-openapi-12.0.0.openapi.json"),
            Some("jellyfin-openapi-12.0.0")
        );
    }

    #[test]
    fn flavor_of_rejects_unrecognized_names() {
        assert_eq!(flavor_of("readme.md"), None);
        assert_eq!(flavor_of("arr.json"), None);
        assert_eq!(flavor_of("arr.openapi.txt"), None);
        assert_eq!(flavor_of(""), None);
    }

    #[test]
    fn parse_spec_value_reads_json_by_leading_brace() {
        let v = parse_spec_value(r#"{"openapi":"3.0.0"}"#, "f").expect("json parses");
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"openapi":"3.0.0"}"#);
    }

    #[test]
    fn parse_spec_value_reads_json_with_leading_whitespace() {
        let v = parse_spec_value("   \n  {\"a\":1}", "f").expect("json parses");
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"a":1}"#);
    }

    #[test]
    fn parse_spec_value_reads_yaml_otherwise() {
        let v = parse_spec_value("openapi: 3.0.0\ninfo:\n  title: x\n", "f").expect("yaml parses");
        let s = serde_json::to_string(&v).unwrap();
        assert!(s.contains(r#""openapi":"3.0.0""#), "got {s}");
        assert!(s.contains(r#""title":"x""#), "got {s}");
    }

    #[test]
    fn parse_spec_value_json_error_names_flavor() {
        let err = parse_spec_value("{ not valid json", "myflav").unwrap_err();
        assert!(
            format!("{err:#}").contains("parse myflav as JSON"),
            "context should name the flavor and JSON path: {err:#}"
        );
    }

    #[test]
    fn parse_spec_value_yaml_error_names_flavor() {
        let err = parse_spec_value("a:\n\t- bad\n", "yflav").unwrap_err();
        assert!(
            format!("{err:#}").contains("parse yflav as YAML"),
            "context should name the flavor and YAML path: {err:#}"
        );
    }

    #[test]
    fn is_ident_matches_only_bare_last_segment() {
        assert!(is_ident(&syn::parse_quote!(bool), "bool"));
        assert!(is_ident(&syn::parse_quote!(std::primitive::bool), "bool"));
        assert!(!is_ident(&syn::parse_quote!(bool), "f64"));
        assert!(!is_ident(&syn::parse_quote!(Option<bool>), "Option"));
        assert!(!is_ident(&syn::parse_quote!(<T as Trait>::bool), "bool"));
    }

    #[test]
    fn option_inner_extracts_generic_and_rejects_non_option() {
        let ty: syn::Type = syn::parse_quote!(Option<bool>);
        assert!(is_ident(option_inner(&ty).expect("has inner"), "bool"));
        let ty: syn::Type = syn::parse_quote!(std::option::Option<f64>);
        assert!(is_ident(option_inner(&ty).expect("inner"), "f64"));
        assert!(option_inner(&syn::parse_quote!(bool)).is_none());
        assert!(option_inner(&syn::parse_quote!(Option)).is_none());
    }

    #[test]
    fn lenient_bool_fn_maps_bool_shapes() {
        assert_eq!(
            lenient_bool_fn(&syn::parse_quote!(bool)),
            Some("::plugin_toolkit::serde_ext::bool_lenient")
        );
        assert_eq!(
            lenient_bool_fn(&syn::parse_quote!(Option<bool>)),
            Some("::plugin_toolkit::serde_ext::opt_bool_lenient")
        );
        assert_eq!(lenient_bool_fn(&syn::parse_quote!(String)), None);
        assert_eq!(lenient_bool_fn(&syn::parse_quote!(Option<String>)), None);
    }

    #[test]
    fn lenient_number_fn_maps_f64_shapes() {
        assert_eq!(
            lenient_number_fn(&syn::parse_quote!(f64)),
            Some("::plugin_toolkit::serde_ext::f64_lenient")
        );
        assert_eq!(
            lenient_number_fn(&syn::parse_quote!(Option<f64>)),
            Some("::plugin_toolkit::serde_ext::opt_f64_lenient")
        );
        assert_eq!(lenient_number_fn(&syn::parse_quote!(f32)), None);
        assert_eq!(lenient_number_fn(&syn::parse_quote!(i64)), None);
    }

    #[test]
    fn has_deserialize_with_detects_only_serde_attr() {
        let field: syn::Field = syn::parse_quote! {
            #[serde(deserialize_with = "x")] a: bool
        };
        assert!(has_deserialize_with(&field.attrs));
        let field: syn::Field = syn::parse_quote! {
            #[serde(default)] a: bool
        };
        assert!(!has_deserialize_with(&field.attrs));
        let field: syn::Field = syn::parse_quote! {
            #[doc = "deserialize_with"] a: bool
        };
        assert!(!has_deserialize_with(&field.attrs));
    }

    #[test]
    fn field_has_serde_rename_detects_rename() {
        let field: syn::Field = syn::parse_quote! {
            #[serde(rename = "Guid")] a: String
        };
        assert!(field_has_serde_rename(&field.attrs));
        let field: syn::Field = syn::parse_quote! {
            #[serde(default)] a: String
        };
        assert!(!field_has_serde_rename(&field.attrs));
    }

    #[test]
    fn make_serde_rename_carries_wire_key() {
        use quote::ToTokens;
        let attr = make_serde_rename("Guid");
        let s = attr.to_token_stream().to_string();
        assert!(s.contains("serde"), "got {s}");
        assert!(s.contains("rename"), "got {s}");
        assert!(s.contains("Guid"), "got {s}");
    }

    #[test]
    fn anchor_lenient_bools_touches_bool_fields_and_recurses() {
        let mut file: syn::File = syn::parse_quote! {
            struct Top {
                a: bool,
                b: Option<bool>,
                c: String,
                #[serde(deserialize_with = "custom")] d: bool,
            }
            mod inner {
                struct Nested { e: bool }
            }
        };
        let n = anchor_lenient_bools(&mut file.items);
        assert_eq!(n, 3);
        let out = prettyplease::unparse(&file);
        assert!(out.contains("::plugin_toolkit::serde_ext::bool_lenient"));
        assert!(out.contains("::plugin_toolkit::serde_ext::opt_bool_lenient"));
        assert!(out.contains("custom"));
    }

    #[test]
    fn anchor_lenient_bools_is_idempotent() {
        let mut file: syn::File = syn::parse_quote! {
            struct S { a: bool }
        };
        assert_eq!(anchor_lenient_bools(&mut file.items), 1);
        assert_eq!(anchor_lenient_bools(&mut file.items), 0);
    }

    #[test]
    fn anchor_lenient_numbers_touches_f64_fields_and_recurses() {
        let mut file: syn::File = syn::parse_quote! {
            struct Top {
                a: f64,
                b: Option<f64>,
                c: i64,
            }
            mod inner {
                struct Nested { d: f64 }
            }
        };
        let n = anchor_lenient_numbers(&mut file.items);
        assert_eq!(n, 3);
        let out = prettyplease::unparse(&file);
        assert!(out.contains("::plugin_toolkit::serde_ext::f64_lenient"));
        assert!(out.contains("::plugin_toolkit::serde_ext::opt_f64_lenient"));
    }

    #[test]
    fn anchor_serde_derives_adds_crate_only_when_missing() {
        let mut file: syn::File = syn::parse_quote! {
            #[derive(serde::Serialize)]
            struct A { x: i32 }

            #[derive(serde::Serialize)]
            #[serde(crate = "already")]
            struct B { y: i32 }

            #[derive(Debug)]
            struct C { z: i32 }

            #[derive(serde::Deserialize)]
            enum E { V }

            mod inner {
                #[derive(serde::Serialize)]
                struct D { w: i32 }
            }
        };
        anchor_serde_derives(&mut file.items);
        let out = prettyplease::unparse(&file);
        assert!(out.contains(r#"#[serde(crate = "::plugin_toolkit::serde")]"#));
        assert!(out.contains(r#"crate = "already""#));
        assert_eq!(
            out.matches("::plugin_toolkit::serde").count(),
            3,
            "unexpected anchor count in:\n{out}"
        );
    }

    #[test]
    fn dedupe_struct_fields_renames_collisions_and_pins_wire_key() {
        let mut file: syn::File = syn::parse_quote! {
            struct S {
                guid: String,
                guid: String,
                guid: String,
            }
        };
        let renames = dedupe_struct_fields(&mut file);
        assert_eq!(
            renames,
            vec![
                ("S".to_owned(), "guid".to_owned(), "guid_2".to_owned()),
                ("S".to_owned(), "guid".to_owned(), "guid_3".to_owned()),
            ]
        );
        let out = prettyplease::unparse(&file);
        assert!(out.contains("guid_2"));
        assert!(out.contains("guid_3"));
        assert_eq!(out.matches(r#"rename = "guid""#).count(), 2);
    }

    #[test]
    fn dedupe_struct_fields_preserves_existing_rename() {
        let mut file: syn::File = syn::parse_quote! {
            struct S {
                guid: String,
                #[serde(rename = "Guid")] guid: String,
            }
        };
        let renames = dedupe_struct_fields(&mut file);
        assert_eq!(renames.len(), 1);
        let out = prettyplease::unparse(&file);
        assert!(out.contains(r#"rename = "Guid""#));
        assert!(!out.contains(r#"rename = "guid""#));
        assert!(out.contains("guid_2"));
    }

    #[test]
    fn dedupe_struct_fields_ignores_unit_and_tuple_structs() {
        let mut file: syn::File = syn::parse_quote! {
            struct Unit;
            struct Tuple(String, String);
        };
        assert!(dedupe_struct_fields(&mut file).is_empty());
    }

    #[test]
    fn dedupe_struct_fields_leaves_unique_fields_alone() {
        let mut file: syn::File = syn::parse_quote! {
            struct S { a: String, b: String }
        };
        assert!(dedupe_struct_fields(&mut file).is_empty());
        let out = prettyplease::unparse(&file);
        assert!(!out.contains("_2"));
    }

    #[test]
    fn redirect_crate_rewrites_bare_and_absolute_without_doubling() {
        let out = redirect_crate("serde::Serialize and ::serde::Deserialize", "serde");
        assert_eq!(
            out,
            "::plugin_toolkit::serde::Serialize and ::plugin_toolkit::serde::Deserialize"
        );
    }

    #[test]
    fn rewrite_codegen_paths_orders_serde_json_before_serde() {
        let out = rewrite_codegen_paths("serde_json::Value serde::Serialize");
        assert!(
            out.contains("::plugin_toolkit::serde_json::Value"),
            "got {out}"
        );
        assert!(
            out.contains("::plugin_toolkit::serde::Serialize"),
            "got {out}"
        );
        assert!(
            !out.contains("plugin_toolkit::serde_json::plugin_toolkit"),
            "got {out}"
        );
    }

    #[test]
    fn rewrite_codegen_paths_covers_all_redirected_crates() {
        let out = rewrite_codegen_paths(
            "progenitor_client::A regress::B futures_core::C bytes::D reqwest::E",
        );
        for expect in [
            "::plugin_toolkit::progenitor_client::A",
            "::plugin_toolkit::regress::B",
            "::plugin_toolkit::futures_core::C",
            "::plugin_toolkit::bytes::D",
            "::plugin_toolkit::reqwest::E",
        ] {
            assert!(out.contains(expect), "missing {expect} in {out}");
        }
    }

    #[test]
    fn inject_exec_envelope_replaces_the_empty_impl() {
        let src = "before\nimpl ClientHooks<()> for &Client {}\nafter".to_owned();
        let out = inject_exec_envelope(src, "data", "tag", "flav").unwrap();
        assert!(out.contains("before\n"));
        assert!(out.contains("after"));
        assert!(!out.contains("impl ClientHooks<()> for &Client {}"));
        assert!(out.contains(
            "::plugin_toolkit::api_client::exec_peeling_envelope(self.client(), request, \"data\")"
        ));
    }

    const MINIMAL_30: &str = r#"{"openapi":"3.0.0","info":{"title":"t","version":"1"},"paths":{"/ping":{"get":{"operationId":"ping","responses":{"200":{"description":"ok"}}}}}}"#;

    #[test]
    fn codegen_one_emits_toolkit_anchored_source() {
        let out = codegen_one(MINIMAL_30, "flav", "tag", None, CodegenOptions::default())
            .expect("codegen");
        assert!(
            out.contains("::plugin_toolkit::progenitor_client::"),
            "progenitor_client should be redirected: {out}"
        );
        assert!(
            !out.contains(" progenitor_client::"),
            "bare path leaked: {out}"
        );
        assert!(out.contains("ping"), "operation method missing: {out}");
        assert!(
            out.contains("impl ClientHooks<()> for &Client {}"),
            "empty impl should remain when no envelope key: {out}"
        );
    }

    #[test]
    fn codegen_one_with_envelope_key_injects_exec_override() {
        let opts = CodegenOptions {
            envelope_key: Some("data"),
            ..Default::default()
        };
        let out = codegen_one(MINIMAL_30, "flav", "tag", None, opts).expect("codegen");
        assert!(!out.contains("impl ClientHooks<()> for &Client {}"));
        assert!(
            out.contains(
                "::plugin_toolkit::api_client::exec_peeling_envelope(self.client(), request, \"data\")"
            ),
            "exec override missing: {out}"
        );
    }

    #[test]
    fn codegen_one_lowers_31_spec() {
        let spec = r#"{
            "openapi":"3.1.0",
            "info":{"title":"t","version":"1"},
            "paths":{"/ping":{"get":{"operationId":"ping","responses":{"200":{
                "description":"ok",
                "content":{"application/json":{"schema":{
                    "type":"object",
                    "properties":{"name":{"type":["string","null"]}}
                }}}
            }}}}}
        }"#;
        let out =
            codegen_one(spec, "flav", "tag", None, CodegenOptions::default()).expect("codegen 3.1");
        assert!(out.contains("ping"), "operation method missing: {out}");
    }

    #[test]
    fn codegen_one_prunes_to_keep_list() {
        let spec = r#"{
            "openapi":"3.0.0",
            "info":{"title":"t","version":"1"},
            "paths":{
                "/keep":{"get":{"operationId":"keepOp","responses":{"200":{"description":"ok"}}}},
                "/drop":{"get":{"operationId":"dropOp","responses":{"200":{"description":"ok"}}}}
            }
        }"#;
        let out = codegen_one(
            spec,
            "flav",
            "tag",
            Some(&["/keep"]),
            CodegenOptions::default(),
        )
        .expect("codegen pruned");
        assert!(out.contains("keep_op"), "kept op missing: {out}");
        assert!(!out.contains("drop_op"), "dropped op leaked: {out}");
    }

    #[test]
    fn codegen_one_rejects_invalid_json() {
        let err = codegen_one(
            "{ not json",
            "badflav",
            "tag",
            None,
            CodegenOptions::default(),
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("parse badflav as JSON"),
            "error should name the flavor: {err:#}"
        );
    }

    fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ptb_openapi_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_out_dir_errors() {
        let err = crate::cargo_out::out_dir_from(None, "generate_one").unwrap_err();
        assert!(
            format!("{err:#}").contains("OUT_DIR not set"),
            "expected OUT_DIR error: {err:#}"
        );
    }

    #[test]
    fn generate_one_writes_codegen_file() {
        let out_dir = unique_tmp_dir("one_out");
        let src_dir = unique_tmp_dir("one_src");
        let spec = src_dir.join("weird-name-1.2.3.json");
        fs::write(&spec, MINIMAL_30).unwrap();
        write_one(&spec, &out_dir, "svc", "tag", &["/ping"]).expect("write_one");
        let emitted = out_dir.join("svc_codegen.rs");
        let body = fs::read_to_string(&emitted).expect("codegen file written");
        assert!(body.contains("ping"), "emitted client missing op: {body}");
        assert!(body.contains("::plugin_toolkit::progenitor_client::"));
    }

    #[test]
    fn generate_all_scans_dir_and_skips_non_specs() {
        let specs_dir = unique_tmp_dir("all_specs");
        let out_dir = unique_tmp_dir("all_out");
        fs::write(specs_dir.join("alpha.openapi.json"), MINIMAL_30).unwrap();
        fs::write(specs_dir.join("beta.openapi.json"), MINIMAL_30).unwrap();
        fs::write(specs_dir.join("README.md"), "not a spec").unwrap();
        generate_into(&specs_dir, &out_dir, "tag", &[], CodegenOptions::default())
            .expect("generate_into");
        assert!(out_dir.join("alpha_codegen.rs").is_file());
        assert!(out_dir.join("beta_codegen.rs").is_file());
        assert!(!out_dir.join("README_codegen.rs").exists());
    }

    #[test]
    fn generate_selected_prunes_named_flavor_only() {
        let specs_dir = unique_tmp_dir("sel_specs");
        let out_dir = unique_tmp_dir("sel_out");
        let two_path = r#"{
            "openapi":"3.0.0",
            "info":{"title":"t","version":"1"},
            "paths":{
                "/keep":{"get":{"operationId":"keepOp","responses":{"200":{"description":"ok"}}}},
                "/drop":{"get":{"operationId":"dropOp","responses":{"200":{"description":"ok"}}}}
            }
        }"#;
        fs::write(specs_dir.join("svc.openapi.json"), two_path).unwrap();
        generate_into(
            &specs_dir,
            &out_dir,
            "tag",
            &[("svc", &["/keep"])],
            CodegenOptions::default(),
        )
        .expect("generate_into");
        let body = fs::read_to_string(out_dir.join("svc_codegen.rs")).unwrap();
        assert!(body.contains("keep_op"), "kept op missing: {body}");
        assert!(!body.contains("drop_op"), "dropped op leaked: {body}");
    }

    #[test]
    fn generate_all_with_options_lenient_flags_run() {
        let specs_dir = unique_tmp_dir("opt_specs");
        let out_dir = unique_tmp_dir("opt_out");
        fs::write(specs_dir.join("svc.openapi.json"), MINIMAL_30).unwrap();
        let opts = CodegenOptions {
            lenient_booleans: true,
            lenient_numbers: true,
            ..Default::default()
        };
        generate_into(&specs_dir, &out_dir, "tag", &[], opts).expect("generate_into");
        assert!(out_dir.join("svc_codegen.rs").is_file());
    }

    #[test]
    fn generate_inner_reports_missing_specs_dir() {
        let out_dir = unique_tmp_dir("miss_out");
        let missing = out_dir.join("does_not_exist");
        let err =
            generate_into(&missing, &out_dir, "tag", &[], CodegenOptions::default()).unwrap_err();
        assert!(
            format!("{err:#}").contains("read"),
            "expected read-dir error: {err:#}"
        );
    }

    #[test]
    fn inject_exec_envelope_returns_src_when_impl_absent() {
        let src = "no matching impl here".to_owned();
        let out = inject_exec_envelope(src.clone(), "data", "tag", "flav").unwrap();
        assert_eq!(out, src);
    }
}
