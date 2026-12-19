//! OpenAPI codegen helper for plugin `build.rs` files.
//!
//! Walks `<dir>/<flavor>.openapi.json`, runs the shared normalize pass
//! ([`openapi::normalize::for_progenitor`]), runs progenitor, and writes
//! `<flavor>_codegen.rs` into `OUT_DIR`. The plugin then `include!`s each
//! emitted file from its `src/lib.rs`.
//!
//! Drop a new spec file in → next build emits a new module.
//!
//! Filename convention: `<flavor>.openapi.json`. The flavor (basename
//! minus suffix) becomes both the module ident and the codegen filename.
//!
//! [`generate_all`] codegens the whole spec. [`generate_selected`] first
//! prunes each spec to a per-flavor keep-list of paths (plus the transitive
//! `$ref` closure of the schemas they touch) — use it for large upstream
//! specs where progenitor on the full document would emit hundreds of unused
//! types. See [`crate::prune`].

// `Value` models the raw upstream OpenAPI tree (possibly 3.1 pre-lowering);
// there is no fixed struct to deserialize into at this stage. Same stance as
// `openapi::lower_31` and `crate::prune`.
#![allow(clippy::disallowed_types)]

use std::{fs, path::Path};

use anyhow::{Context, Result};
use serde_json::value::Value;

/// Spec filename suffixes the codegen pipeline accepts. The basename minus the
/// matched suffix becomes the flavor (module) name.
const SPEC_SUFFIXES: &[&str] = &[".openapi.json", ".openapi.yaml", ".openapi.yml"];

/// Parse raw spec text (JSON or YAML) into the raw OpenAPI value tree.
/// Detection mirrors `openapi::parse_str`: a document starting with `{` is
/// JSON, everything else is YAML. YAML maps cleanly onto the same value model,
/// so a 3.1 YAML spec rides the same lower -> prune -> normalize path as JSON.
pub(crate) fn parse_spec_value(raw: &str, flavor: &str) -> Result<Value> {
    if raw.trim_start().starts_with('{') {
        serde_json::from_str(raw).with_context(|| format!("parse {flavor} as JSON"))
    } else {
        utils::yaml::from_str(raw).with_context(|| format!("parse {flavor} as YAML"))
    }
}

/// Strip a recognized spec suffix from a filename, returning the flavor name.
fn flavor_of(file_name: &str) -> Option<&str> {
    SPEC_SUFFIXES
        .iter()
        .find_map(|suffix| file_name.strip_suffix(suffix))
}

/// Generate typed clients for every `*.openapi.json` spec under `specs_dir`.
///
/// `plugin_tag` is prepended to cargo warning lines emitted by the
/// normalize pass — typically the plugin name (e.g. `"arr"`).
///
/// Each spec produces `<OUT_DIR>/<flavor>_codegen.rs`. Caller `include!`s
/// these files from `src/lib.rs`.
pub fn generate_all(specs_dir: impl AsRef<Path>, plugin_tag: &str) -> Result<()> {
    generate_inner(
        specs_dir.as_ref(),
        plugin_tag,
        &[],
        CodegenOptions::default(),
    )
}

/// Opt-in adaptations for APIs whose wire representation diverges from the
/// vendored spec. Both default off, so [`generate_all`] is the zero-quirk path.
#[derive(Clone, Copy, Default)]
pub struct CodegenOptions<'a> {
    /// Fully-qualified path to a plugin `fn(serde_json::Value) -> Option<serde_json::Value>`
    /// that peels each response body before the typed types deserialize it (e.g.
    /// Proxmox's `{"data": …}` envelope). See [`generate_all_with_options`].
    pub unwrapper: Option<&'a str>,
    /// Anchor `::plugin_toolkit::serde_ext::{bool_lenient, opt_bool_lenient}` on
    /// every generated `bool` / `Option<bool>` field, so booleans documented as
    /// such but serialized as integer `0`/`1` (Proxmox VE) still deserialize.
    pub lenient_booleans: bool,
    /// Anchor `::plugin_toolkit::serde_ext::{f64_lenient, opt_f64_lenient}` on
    /// every generated `f64` / `Option<f64>` field, so numbers documented as
    /// `number` but serialized as quoted strings (`"0.00"` — Proxmox VE's PSI
    /// `pressure*` fields) still deserialize. The type stays `f64`.
    pub lenient_numbers: bool,
}

/// Like [`generate_all`], but applies the [`CodegenOptions`] wire-adaptation
/// quirks — for APIs whose live wire body diverges from the vendored spec.
///
/// - `unwrapper`: rather than bake one envelope convention into core, the plugin
///   exposes *how it unwraps* — a `fn(serde_json::Value) -> Option<serde_json::Value>`
///   whose path the injected `exec` hook hands to
///   [`plugin_toolkit::api_client::exec_with_unwrapper`]. Peels Proxmox's
///   `{"data": …}` (and any single- or multi-key envelope) at the transport
///   layer so the generated types stay the plain inner shape.
/// - `lenient_booleans`: keep fields the docs declare `boolean` typed as `bool`
///   while still accepting the integer `0`/`1` many APIs actually serialize.
///
/// Both leave the generated types matching the documented schema; only the
/// deserialize/transport seam adapts. No plugin call site touches either quirk.
pub fn generate_all_with_options(
    specs_dir: impl AsRef<Path>,
    plugin_tag: &str,
    options: CodegenOptions<'_>,
) -> Result<()> {
    generate_inner(specs_dir.as_ref(), plugin_tag, &[], options)
}

/// Like [`generate_all`], but prune each named flavor to a keep-list of paths
/// before codegen. `keep` maps `flavor -> &[path]`; a flavor absent from
/// `keep` is codegenned whole (same as [`generate_all`]). Pruning runs *after*
/// any 3.1→3.0 lowering so the keep-list is matched against the final path set.
///
/// ```no_run
/// # use plugin_toolkit_build::openapi::generate_selected;
/// # fn main() -> anyhow::Result<()> {
/// generate_selected("specs", "jellyfin", &[
///     ("jellyfin", &["/System/Info", "/Sessions", "/Library/VirtualFolders"]),
/// ])?;
/// # Ok(())
/// # }
/// ```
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

/// Codegen a single spec file under an explicit `flavor` module name,
/// pruning to `keep_paths` (empty = whole spec). Use this when the vendored
/// spec filename does not follow the `<flavor>.openapi.json` convention —
/// e.g. an upstream-versioned `jellyfin-openapi-12.0.0.json` — so the file can
/// stay named as published while still emitting a clean `<flavor>` module.
///
/// Produces `<OUT_DIR>/<flavor>_codegen.rs`.
pub fn generate_one(
    spec_path: impl AsRef<Path>,
    flavor: &str,
    plugin_tag: &str,
    keep_paths: &[&str],
) -> Result<()> {
    let spec_path = spec_path.as_ref();
    let out_dir = std::env::var_os("OUT_DIR")
        .map(std::path::PathBuf::from)
        .context("OUT_DIR not set — generate_one must be called from build.rs")?;
    println!("cargo:rerun-if-changed={}", spec_path.display());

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
    let out_dir = std::env::var_os("OUT_DIR")
        .map(std::path::PathBuf::from)
        .context("OUT_DIR not set — generate_* must be called from build.rs")?;

    println!("cargo:rerun-if-changed={}", specs_dir.display());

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
        println!("cargo:rerun-if-changed={}", spec_path.display());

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

/// Run the full lower → prune → normalize → progenitor pipeline for one spec
/// and return the formatted Rust source.
pub(crate) fn codegen_one(
    raw: &str,
    flavor: &str,
    plugin_tag: &str,
    keep_paths: Option<&[&str]>,
    options: CodegenOptions<'_>,
) -> Result<String> {
    // Parse to a raw JSON value first so we can detect the spec version.
    // `openapiv3` models OpenAPI 3.0 and fails on 3.1-only constructs
    // (`type: [..,"null"]`, numeric `exclusiveMinimum`, …), so a 3.1
    // document must be lowered to 3.0 *before* it can deserialize into
    // `openapiv3::OpenAPI`. 3.0 specs pass straight through unchanged.
    // Raw JSON value: the input is, by construction, not yet a valid
    // `openapiv3` document (it may be 3.1), so there is no typed struct to
    // deserialize into at this stage — the lowering pass rewrites the
    // open-ended upstream tree before it becomes typed.
    let mut value: Value = parse_spec_value(raw, flavor)?;

    if openapi::lower_31::is_31(&value) {
        let lowering = openapi::lower_31::lower_to_30(&mut value)
            .with_context(|| format!("lower 3.1 -> 3.0 for {flavor}"))?;
        lowering.emit_cargo_warnings(&format!("{plugin_tag}::{flavor}"));
    }

    if let Some(paths) = keep_paths {
        let kept = crate::prune::to_paths(&mut value, paths)
            .with_context(|| format!("prune {flavor} to keep-list"))?;
        println!(
            "cargo:warning={plugin_tag}::{flavor}: pruned to {} path(s), {} schema(s) retained",
            paths.len(),
            kept.len()
        );
    }

    let mut spec: openapiv3::OpenAPI = serde_json::value::from_value(value)
        .with_context(|| format!("parse {flavor} as openapiv3"))?;

    let report = openapi::normalize::for_progenitor(&mut spec);
    report.emit_cargo_warnings(&format!("{plugin_tag}::{flavor}"));

    let tokens = progenitor::Generator::default()
        .generate_tokens(&spec)
        .with_context(|| format!("progenitor codegen for {flavor}"))?;
    let mut ast = syn2::parse2(tokens).context("parse generated tokens")?;
    for (st, old, new) in dedupe_struct_fields(&mut ast) {
        println!(
            "cargo:warning={plugin_tag}::{flavor}: renamed duplicate field {st}.{old} -> {new} (wire key preserved)"
        );
    }
    // Anchor serde derives to the toolkit's serde *before* unparsing: progenitor
    // emits `#[derive(::serde::Serialize, …)]` with no `#[serde(crate = …)]`, so
    // the derive macro would emit `::serde::*` impl paths and the plugin would
    // need a direct serde dep. (Same fix as the GraphQL codegen.)
    anchor_serde_derives(&mut ast.items);
    // Anchor lenient bool deserializers on `bool` / `Option<bool>` fields when
    // the plugin opted in — for APIs (Proxmox VE) that document booleans but
    // serialize integer 0/1. Runs on the AST before unparse so the attribute is
    // rendered by prettyplease alongside the field.
    if options.lenient_booleans {
        let n = anchor_lenient_bools(&mut ast.items);
        println!(
            "cargo:warning={plugin_tag}::{flavor}: anchored lenient bool deserializer on {n} field(s)"
        );
    }
    if options.lenient_numbers {
        let n = anchor_lenient_numbers(&mut ast.items);
        println!(
            "cargo:warning={plugin_tag}::{flavor}: anchored lenient number deserializer on {n} field(s)"
        );
    }
    // Map progenitor's external time/id types onto orca-owned surfaces so the
    // generated client carries neither chrono nor uuid (plugins stay thin —
    // proxmox carries neither). Runs on the AST before unparse.
    let n_time = rewrite_time_types(&mut ast);
    if n_time > 0 {
        println!(
            "cargo:warning={plugin_tag}::{flavor}: mapped {n_time} chrono/uuid type(s) to ::plugin_toolkit::time::Timestamp / String"
        );
    }
    let src = rewrite_codegen_paths(&prettyplease::unparse(&ast));
    Ok(match options.unwrapper {
        Some(path) => inject_exec_unwrapper(src, path, plugin_tag, flavor),
        None => src,
    })
}

/// Rewrite progenitor's external time/id types onto orca-owned surfaces, in
/// every type position (struct fields, method signatures, type aliases, and
/// nested generics like `Vec<…>` / `Option<…>`):
///
/// * `chrono::DateTime<_>` → `::plugin_toolkit::time::Timestamp` (the orca-owned
///   [`utils::time::Timestamp`], re-exported by the toolkit; rfc3339 serde).
/// * `chrono::Naive{Date,DateTime,Time}` → `String` (no orca date-only type).
/// * `uuid::Uuid` → `String` (orca treats ids as opaque strings; see `utils::id`).
///
/// So the generated client depends on neither chrono nor uuid — plugins stay
/// thin (proxmox carries neither, having no such formats). Returns the count of
/// types rewritten. Recurse-first so nested generics are resolved before an
/// outer type is replaced wholesale.
fn rewrite_time_types(file: &mut syn2::File) -> usize {
    struct Rewriter {
        count: usize,
    }
    impl syn2::visit_mut::VisitMut for Rewriter {
        fn visit_type_mut(&mut self, ty: &mut syn2::Type) {
            syn2::visit_mut::visit_type_mut(self, ty);
            if let syn2::Type::Path(p) = ty
                && p.qself.is_none()
            {
                let head = p.path.segments.first().map(|s| s.ident.to_string());
                let last = p.path.segments.last().map(|s| s.ident.to_string());
                match (head.as_deref(), last.as_deref()) {
                    (Some("chrono"), Some("DateTime")) => {
                        *ty = syn2::parse_quote!(::plugin_toolkit::time::Timestamp);
                        self.count += 1;
                    }
                    (Some("chrono"), Some("NaiveDate" | "NaiveDateTime" | "NaiveTime"))
                    | (Some("uuid"), Some("Uuid")) => {
                        *ty = syn2::parse_quote!(String);
                        self.count += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    let mut r = Rewriter { count: 0 };
    syn2::visit_mut::VisitMut::visit_file_mut(&mut r, file);
    r.count
}

/// Anchor `::plugin_toolkit::serde_ext::{bool_lenient, opt_bool_lenient}` on
/// every `bool` / `Option<bool>` struct field, recursing into the generated
/// module tree. Returns the number of fields touched. Mirrors
/// [`anchor_serde_derives`]. A field that already carries `deserialize_with` is
/// left alone, so this is idempotent and never fights a hand-authored override.
fn anchor_lenient_bools(items: &mut [syn2::Item]) -> usize {
    let mut count = 0;
    for item in items.iter_mut() {
        match item {
            syn2::Item::Mod(m) => {
                if let Some((_, inner)) = m.content.as_mut() {
                    count += anchor_lenient_bools(inner);
                }
            }
            syn2::Item::Struct(s) => {
                for field in &mut s.fields {
                    if let Some(with) = lenient_bool_fn(&field.ty)
                        && !has_deserialize_with(&field.attrs)
                    {
                        // Only `deserialize_with`: progenitor already emits
                        // `#[serde(default, …)]` on optional fields, so adding
                        // `default` here would duplicate it; a required `bool`
                        // keeps its original "key must be present" contract.
                        let attr: syn2::Attribute = syn2::parse_quote!(
                            #[serde(deserialize_with = #with)]
                        );
                        field.attrs.push(attr);
                        count += 1;
                    }
                }
            }
            _ => {}
        }
    }
    count
}

/// The lenient-deserializer path for a field type, or `None` if it isn't a
/// bare `bool` or `Option<bool>`.
fn lenient_bool_fn(ty: &syn2::Type) -> Option<&'static str> {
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

/// Anchor `::plugin_toolkit::serde_ext::{f64_lenient, opt_f64_lenient}` on every
/// `f64` / `Option<f64>` struct field, recursing into the generated module tree.
/// Returns the number of fields touched. Mirrors [`anchor_lenient_bools`]; a
/// field that already carries `deserialize_with` is left alone (idempotent).
fn anchor_lenient_numbers(items: &mut [syn2::Item]) -> usize {
    let mut count = 0;
    for item in items.iter_mut() {
        match item {
            syn2::Item::Mod(m) => {
                if let Some((_, inner)) = m.content.as_mut() {
                    count += anchor_lenient_numbers(inner);
                }
            }
            syn2::Item::Struct(s) => {
                for field in &mut s.fields {
                    if let Some(with) = lenient_number_fn(&field.ty)
                        && !has_deserialize_with(&field.attrs)
                    {
                        let attr: syn2::Attribute = syn2::parse_quote!(
                            #[serde(deserialize_with = #with)]
                        );
                        field.attrs.push(attr);
                        count += 1;
                    }
                }
            }
            _ => {}
        }
    }
    count
}

/// The lenient-deserializer path for a field type, or `None` if it isn't a
/// bare `f64` or `Option<f64>`.
fn lenient_number_fn(ty: &syn2::Type) -> Option<&'static str> {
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

/// True if `ty` is a path ending in the single segment `ident` (e.g. `bool`).
fn is_ident(ty: &syn2::Type, ident: &str) -> bool {
    matches!(ty, syn2::Type::Path(p)
        if p.qself.is_none()
            && p.path.segments.last().is_some_and(|s| s.ident == ident
                && matches!(s.arguments, syn2::PathArguments::None)))
}

/// If `ty` is `Option<T>` (however the path is spelled), return `T`.
fn option_inner(ty: &syn2::Type) -> Option<&syn2::Type> {
    let syn2::Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != "Option" {
        return None;
    }
    let syn2::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| match a {
        syn2::GenericArgument::Type(t) => Some(t),
        _ => None,
    })
}

/// True if the field already sets a serde `deserialize_with`.
fn has_deserialize_with(attrs: &[syn2::Attribute]) -> bool {
    use quote::ToTokens;
    attrs.iter().any(|a| {
        a.path().is_ident("serde") && a.to_token_stream().to_string().contains("deserialize_with")
    })
}

/// Rewire the generated client's `exec` hook to a plugin-supplied unwrapper.
///
/// progenitor emits an empty default `impl ClientHooks<()> for &Client {}`,
/// whose default `exec` just runs the request unchanged. When the plugin
/// declares an unwrapper we replace that empty impl with an `exec` override that
/// routes every response through
/// [`plugin_toolkit::api_client::exec_with_unwrapper`], handing it the plugin's
/// `unwrapper_path` — a pure `fn(serde_json::Value) -> Option<serde_json::Value>`
/// that peels the body (Proxmox's `{"data": …}`, etc.) before the typed types
/// deserialize it. A client with no declared unwrapper keeps the empty default,
/// so bodies pass through untouched — "if a client has an unwrapper use it,
/// otherwise don't." String-level rather than AST: the emitted impl is a fixed,
/// argument-free token sequence, so an exact-text swap is unambiguous. The
/// override names only `::plugin_toolkit::*` paths plus the trait items the
/// generated file already `use`s, so progenitor stays fully behind the toolkit.
fn inject_exec_unwrapper(
    src: String,
    unwrapper_path: &str,
    plugin_tag: &str,
    flavor: &str,
) -> String {
    const EMPTY_IMPL: &str = "impl ClientHooks<()> for &Client {}";
    let override_impl = format!(
        "impl ClientHooks<()> for &Client {{\n    \
         #[allow(clippy::manual_async_fn)]\n    \
         async fn exec(\n        &self,\n        \
         request: ::plugin_toolkit::reqwest::Request,\n        \
         _info: &OperationInfo,\n    ) -> \
         ::plugin_toolkit::reqwest::Result<::plugin_toolkit::reqwest::Response> {{\n        \
         ::plugin_toolkit::api_client::exec_with_unwrapper(self.client(), request, {unwrapper_path}).await\n    }}\n}}"
    );
    if let Some(idx) = src.find(EMPTY_IMPL) {
        let mut out = String::with_capacity(src.len() + override_impl.len());
        out.push_str(&src[..idx]);
        out.push_str(&override_impl);
        out.push_str(&src[idx + EMPTY_IMPL.len()..]);
        out
    } else {
        println!(
            "cargo:warning={plugin_tag}::{flavor}: unwrapper requested but the empty \
             `impl ClientHooks<()> for &Client {{}}` was not found in generated output; \
             response bodies will NOT be unwrapped"
        );
        src
    }
}

/// Add `#[serde(crate = "::plugin_toolkit::serde")]` to every struct/enum that
/// derives a serde trait and doesn't already set the crate, recursing into the
/// generated module tree.
fn anchor_serde_derives(items: &mut [syn2::Item]) {
    for item in items.iter_mut() {
        match item {
            syn2::Item::Mod(m) => {
                if let Some((_, inner)) = m.content.as_mut() {
                    anchor_serde_derives(inner);
                }
            }
            syn2::Item::Struct(s) => anchor_attrs(&mut s.attrs),
            syn2::Item::Enum(e) => anchor_attrs(&mut e.attrs),
            _ => {}
        }
    }
}

fn anchor_attrs(attrs: &mut Vec<syn2::Attribute>) {
    use quote::ToTokens;
    let derives_serde = attrs
        .iter()
        .any(|a| a.path().is_ident("derive") && a.to_token_stream().to_string().contains("serde"));
    let already_anchored = attrs
        .iter()
        .any(|a| a.path().is_ident("serde") && a.to_token_stream().to_string().contains("crate"));
    if derives_serde && !already_anchored {
        attrs.push(syn2::parse_quote!(#[serde(crate = "::plugin_toolkit::serde")]));
    }
}

/// Redirect the crate-root paths progenitor emits so they resolve through the
/// toolkit re-exports — an OpenAPI plugin then needs no direct dep on serde,
/// serde_json, reqwest, progenitor_client, regress, bytes, or futures_core.
/// progenitor emits fully-qualified `::serde::…` plus the bare
/// `progenitor_client::…` of its prelude `use`; both are rewritten here.
///
/// chrono/uuid are deliberately absent: [`rewrite_time_types`] has already
/// mapped every `chrono::DateTime`/`uuid::Uuid` onto an orca-owned type, so no
/// chrono/uuid path survives to redirect (and the toolkit re-exports neither).
fn rewrite_codegen_paths(s: &str) -> String {
    // Order matters: redirect `serde_json` before `serde` so the shorter rule
    // can't be tempted by the longer name (the segment-boundary `::` already
    // prevents it, but keep it explicit).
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

/// Rewrite `<krate>::…` and `::<krate>::…` to `::plugin_toolkit::<krate>::…`.
/// prettyplease renders paths without spaces (`::serde::`), so the patterns are
/// the bare-name form; a sentinel guards the already-absolute occurrence so it
/// is not double-prefixed. The trailing `::` anchors a segment boundary, so
/// `serde_json` never matches the `serde` rule.
fn redirect_crate(s: &str, krate: &str) -> String {
    let abs = format!("::{krate}::");
    let bare = format!("{krate}::");
    let target = format!("::plugin_toolkit::{krate}::");
    let sentinel = format!("\u{0}{krate}\u{0}");
    let s = s.replace(&abs, &sentinel);
    let s = s.replace(&bare, &target);
    s.replace(&sentinel, &target)
}

/// progenitor/typify sanitize OpenAPI property names to snake_case Rust idents,
/// so two distinct wire keys (e.g. `Guid` and `guid`, or `Rating` and `rating`)
/// collapse to the same identifier and produce a struct with a duplicate field —
/// which does not compile. Rather than drop a field or rename a wire key (both
/// lossy), rename only the *later* colliding Rust ident to `<ident>_<n>` and,
/// if it has no `#[serde(rename = ...)]`, attach one carrying its original wire
/// key. Both fields survive and (de)serialize against their true wire names.
///
/// Returns `(struct, old_ident, new_ident)` for each rename, for cargo warnings.
fn dedupe_struct_fields(file: &mut syn2::File) -> Vec<(String, String, String)> {
    let mut renames = Vec::new();
    dedupe_items(&mut file.items, &mut renames);
    renames
}

fn dedupe_items(items: &mut [syn2::Item], renames: &mut Vec<(String, String, String)>) {
    for item in items.iter_mut() {
        match item {
            syn2::Item::Mod(m) => {
                if let Some((_, inner)) = m.content.as_mut() {
                    dedupe_items(inner, renames);
                }
            }
            syn2::Item::Struct(s) => dedupe_struct(s, renames),
            _ => {}
        }
    }
}

fn dedupe_struct(s: &mut syn2::ItemStruct, renames: &mut Vec<(String, String, String)>) {
    let syn2::Fields::Named(named) = &mut s.fields else {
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
        // Duplicate ident: keep the first, rename this one and pin its wire key.
        if !field_has_serde_rename(&field.attrs) {
            field.attrs.push(make_serde_rename(&base));
        }
        let new_name = format!("{base}_{count}");
        field.ident = Some(syn2::Ident::new(&new_name, ident.span()));
        renames.push((struct_name.clone(), base, new_name));
    }
}

fn field_has_serde_rename(attrs: &[syn2::Attribute]) -> bool {
    use quote::ToTokens;
    attrs
        .iter()
        .any(|a| a.path().is_ident("serde") && a.to_token_stream().to_string().contains("rename"))
}

fn make_serde_rename(wire: &str) -> syn2::Attribute {
    let lit = syn2::LitStr::new(wire, proc_macro2::Span::call_site());
    syn2::parse_quote!(#[serde(rename = #lit)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes every test that reads or mutates the process-global `OUT_DIR`
    /// env var. Under the threaded test harness (`cargo test`, one process) these
    /// would otherwise race — one test removing `OUT_DIR` while another expects
    /// the value it just set. (nextest isolates per process and does not need it.)
    static OUT_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn rewrite_time_types_maps_chrono_and_uuid() {
        // Covers bare, `Option<…>`, `Vec<…>`, and naive-date positions so the
        // recurse-first walk is exercised on nested generics.
        let mut file: syn2::File = syn2::parse_quote! {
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
        // chrono/uuid are handled by rewrite_time_types, not the path rewrite,
        // so the path rewrite must not invent a `plugin_toolkit::chrono` re-export.
        let out = rewrite_codegen_paths("reqwest::Client bytes::Bytes");
        assert!(out.contains("::plugin_toolkit::reqwest::Client"));
        assert!(out.contains("::plugin_toolkit::bytes::Bytes"));
        assert!(!out.contains("plugin_toolkit::chrono"));
        assert!(!out.contains("plugin_toolkit::uuid"));
    }

    // --- flavor_of ---------------------------------------------------------

    #[test]
    fn flavor_of_strips_each_recognized_suffix() {
        assert_eq!(flavor_of("arr.openapi.json"), Some("arr"));
        assert_eq!(flavor_of("arr.openapi.yaml"), Some("arr"));
        assert_eq!(flavor_of("arr.openapi.yml"), Some("arr"));
        // The whole `<flavor>` (which may itself contain dots) is preserved.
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

    // --- parse_spec_value --------------------------------------------------

    #[test]
    fn parse_spec_value_reads_json_by_leading_brace() {
        let v = parse_spec_value(r#"{"openapi":"3.0.0"}"#, "f").expect("json parses");
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"openapi":"3.0.0"}"#);
    }

    #[test]
    fn parse_spec_value_reads_json_with_leading_whitespace() {
        // `trim_start` means indented/blank-prefixed JSON still routes to JSON.
        let v = parse_spec_value("   \n  {\"a\":1}", "f").expect("json parses");
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"a":1}"#);
    }

    #[test]
    fn parse_spec_value_reads_yaml_otherwise() {
        // No leading brace -> YAML path; YAML maps onto the same value model.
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
        // A tab-indented YAML mapping is a hard YAML syntax error.
        let err = parse_spec_value("a:\n\t- bad\n", "yflav").unwrap_err();
        assert!(
            format!("{err:#}").contains("parse yflav as YAML"),
            "context should name the flavor and YAML path: {err:#}"
        );
    }

    // --- is_ident / option_inner ------------------------------------------

    #[test]
    fn is_ident_matches_only_bare_last_segment() {
        assert!(is_ident(&syn2::parse_quote!(bool), "bool"));
        assert!(is_ident(&syn2::parse_quote!(std::primitive::bool), "bool"));
        assert!(!is_ident(&syn2::parse_quote!(bool), "f64"));
        // Type arguments disqualify it (must be `PathArguments::None`).
        assert!(!is_ident(&syn2::parse_quote!(Option<bool>), "Option"));
        // A qself path is not a bare ident.
        assert!(!is_ident(&syn2::parse_quote!(<T as Trait>::bool), "bool"));
    }

    #[test]
    fn option_inner_extracts_generic_and_rejects_non_option() {
        let ty: syn2::Type = syn2::parse_quote!(Option<bool>);
        assert!(is_ident(option_inner(&ty).expect("has inner"), "bool"));
        let ty: syn2::Type = syn2::parse_quote!(std::option::Option<f64>);
        assert!(is_ident(option_inner(&ty).expect("inner"), "f64"));
        assert!(option_inner(&syn2::parse_quote!(bool)).is_none());
        // `Option` without angle-bracketed args yields nothing.
        assert!(option_inner(&syn2::parse_quote!(Option)).is_none());
    }

    // --- lenient_bool_fn / lenient_number_fn ------------------------------

    #[test]
    fn lenient_bool_fn_maps_bool_shapes() {
        assert_eq!(
            lenient_bool_fn(&syn2::parse_quote!(bool)),
            Some("::plugin_toolkit::serde_ext::bool_lenient")
        );
        assert_eq!(
            lenient_bool_fn(&syn2::parse_quote!(Option<bool>)),
            Some("::plugin_toolkit::serde_ext::opt_bool_lenient")
        );
        assert_eq!(lenient_bool_fn(&syn2::parse_quote!(String)), None);
        assert_eq!(lenient_bool_fn(&syn2::parse_quote!(Option<String>)), None);
    }

    #[test]
    fn lenient_number_fn_maps_f64_shapes() {
        assert_eq!(
            lenient_number_fn(&syn2::parse_quote!(f64)),
            Some("::plugin_toolkit::serde_ext::f64_lenient")
        );
        assert_eq!(
            lenient_number_fn(&syn2::parse_quote!(Option<f64>)),
            Some("::plugin_toolkit::serde_ext::opt_f64_lenient")
        );
        assert_eq!(lenient_number_fn(&syn2::parse_quote!(f32)), None);
        assert_eq!(lenient_number_fn(&syn2::parse_quote!(i64)), None);
    }

    // --- has_deserialize_with / field_has_serde_rename --------------------

    #[test]
    fn has_deserialize_with_detects_only_serde_attr() {
        let field: syn2::Field = syn2::parse_quote! {
            #[serde(deserialize_with = "x")] a: bool
        };
        assert!(has_deserialize_with(&field.attrs));
        let field: syn2::Field = syn2::parse_quote! {
            #[serde(default)] a: bool
        };
        assert!(!has_deserialize_with(&field.attrs));
        // A non-serde attr that mentions the word is not counted.
        let field: syn2::Field = syn2::parse_quote! {
            #[doc = "deserialize_with"] a: bool
        };
        assert!(!has_deserialize_with(&field.attrs));
    }

    #[test]
    fn field_has_serde_rename_detects_rename() {
        let field: syn2::Field = syn2::parse_quote! {
            #[serde(rename = "Guid")] a: String
        };
        assert!(field_has_serde_rename(&field.attrs));
        let field: syn2::Field = syn2::parse_quote! {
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

    // --- anchor_lenient_bools / anchor_lenient_numbers --------------------

    #[test]
    fn anchor_lenient_bools_touches_bool_fields_and_recurses() {
        let mut file: syn2::File = syn2::parse_quote! {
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
        // a, b, and nested e -> 3; c is not bool, d already has deserialize_with.
        assert_eq!(n, 3);
        let out = prettyplease::unparse(&file);
        assert!(out.contains("::plugin_toolkit::serde_ext::bool_lenient"));
        assert!(out.contains("::plugin_toolkit::serde_ext::opt_bool_lenient"));
        // The pre-existing custom deserializer is not overwritten.
        assert!(out.contains("custom"));
    }

    #[test]
    fn anchor_lenient_bools_is_idempotent() {
        let mut file: syn2::File = syn2::parse_quote! {
            struct S { a: bool }
        };
        assert_eq!(anchor_lenient_bools(&mut file.items), 1);
        // Second pass: the field now carries deserialize_with, so it is skipped.
        assert_eq!(anchor_lenient_bools(&mut file.items), 0);
    }

    #[test]
    fn anchor_lenient_numbers_touches_f64_fields_and_recurses() {
        let mut file: syn2::File = syn2::parse_quote! {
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

    // --- anchor_serde_derives ---------------------------------------------

    #[test]
    fn anchor_serde_derives_adds_crate_only_when_missing() {
        let mut file: syn2::File = syn2::parse_quote! {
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
        // A got anchored.
        assert!(out.contains(r#"#[serde(crate = "::plugin_toolkit::serde")]"#));
        // B kept its existing crate and was not double-anchored.
        assert!(out.contains(r#"crate = "already""#));
        assert_eq!(
            out.matches("::plugin_toolkit::serde").count(),
            // A struct, E enum, and D nested struct -> 3 additions.
            3,
            "unexpected anchor count in:\n{out}"
        );
        // C has no serde derive, so it is untouched (no serde attr near it).
    }

    // --- dedupe_struct_fields ---------------------------------------------

    #[test]
    fn dedupe_struct_fields_renames_collisions_and_pins_wire_key() {
        let mut file: syn2::File = syn2::parse_quote! {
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
        // The renamed fields pin their original wire key.
        assert_eq!(out.matches(r#"rename = "guid""#).count(), 2);
    }

    #[test]
    fn dedupe_struct_fields_preserves_existing_rename() {
        let mut file: syn2::File = syn2::parse_quote! {
            struct S {
                guid: String,
                #[serde(rename = "Guid")] guid: String,
            }
        };
        let renames = dedupe_struct_fields(&mut file);
        assert_eq!(renames.len(), 1);
        let out = prettyplease::unparse(&file);
        // The already-present rename is kept; no second `rename = "guid"` added.
        assert!(out.contains(r#"rename = "Guid""#));
        assert!(!out.contains(r#"rename = "guid""#));
        assert!(out.contains("guid_2"));
    }

    #[test]
    fn dedupe_struct_fields_ignores_unit_and_tuple_structs() {
        let mut file: syn2::File = syn2::parse_quote! {
            struct Unit;
            struct Tuple(String, String);
        };
        assert!(dedupe_struct_fields(&mut file).is_empty());
    }

    #[test]
    fn dedupe_struct_fields_leaves_unique_fields_alone() {
        let mut file: syn2::File = syn2::parse_quote! {
            struct S { a: String, b: String }
        };
        assert!(dedupe_struct_fields(&mut file).is_empty());
        let out = prettyplease::unparse(&file);
        assert!(!out.contains("_2"));
    }

    // --- redirect_crate / rewrite_codegen_paths ---------------------------

    #[test]
    fn redirect_crate_rewrites_bare_and_absolute_without_doubling() {
        // Bare form gets the prefix; already-absolute form is not double-prefixed.
        let out = redirect_crate("serde::Serialize and ::serde::Deserialize", "serde");
        assert_eq!(
            out,
            "::plugin_toolkit::serde::Serialize and ::plugin_toolkit::serde::Deserialize"
        );
    }

    #[test]
    fn rewrite_codegen_paths_orders_serde_json_before_serde() {
        // The segment boundary must keep `serde_json` from being mangled by the
        // shorter `serde` rule.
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

    // --- inject_exec_unwrapper --------------------------------------------

    #[test]
    fn inject_exec_unwrapper_replaces_the_empty_impl() {
        let src = "before\nimpl ClientHooks<()> for &Client {}\nafter".to_owned();
        let out = inject_exec_unwrapper(src, "my::unwrap", "tag", "flav");
        assert!(out.contains("before\n"));
        assert!(out.contains("after"));
        // The empty impl body is gone, replaced by the override wired to the path.
        assert!(!out.contains("impl ClientHooks<()> for &Client {}"));
        assert!(out.contains(
            "::plugin_toolkit::api_client::exec_with_unwrapper(self.client(), request, my::unwrap)"
        ));
    }

    // --- codegen_one (full pipeline) --------------------------------------

    /// A minimal, valid OpenAPI 3.0 document with a single GET path.
    const MINIMAL_30: &str = r#"{"openapi":"3.0.0","info":{"title":"t","version":"1"},"paths":{"/ping":{"get":{"operationId":"ping","responses":{"200":{"description":"ok"}}}}}}"#;

    #[test]
    fn codegen_one_emits_toolkit_anchored_source() {
        let out = codegen_one(MINIMAL_30, "flav", "tag", None, CodegenOptions::default())
            .expect("codegen");
        // progenitor's crate-root paths are redirected through the toolkit.
        assert!(
            out.contains("::plugin_toolkit::progenitor_client::"),
            "progenitor_client should be redirected: {out}"
        );
        // No bare `progenitor_client::` (without the toolkit prefix) survives.
        assert!(
            !out.contains(" progenitor_client::"),
            "bare path leaked: {out}"
        );
        // The operationId became a client method.
        assert!(out.contains("ping"), "operation method missing: {out}");
        // With no unwrapper the empty default impl passes through untouched.
        assert!(
            out.contains("impl ClientHooks<()> for &Client {}"),
            "empty impl should remain when no unwrapper: {out}"
        );
    }

    #[test]
    fn codegen_one_with_unwrapper_injects_exec_override() {
        let opts = CodegenOptions {
            unwrapper: Some("my::unwrap_fn"),
            ..Default::default()
        };
        let out = codegen_one(MINIMAL_30, "flav", "tag", None, opts).expect("codegen");
        // The empty impl is replaced by the exec override wired to the path.
        assert!(!out.contains("impl ClientHooks<()> for &Client {}"));
        assert!(
            out.contains(
                "::plugin_toolkit::api_client::exec_with_unwrapper(self.client(), request, my::unwrap_fn)"
            ),
            "exec override missing: {out}"
        );
    }

    #[test]
    fn codegen_one_lowers_31_spec() {
        // A 3.1 document (nullable via `type: [..,"null"]`) must be lowered to
        // 3.0 before it can deserialize into openapiv3 and codegen.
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
        // Codegen succeeded and produced the operation method.
        assert!(out.contains("ping"), "operation method missing: {out}");
    }

    #[test]
    fn codegen_one_prunes_to_keep_list() {
        // Two paths; keep only one. codegen still succeeds and the dropped
        // operationId must not appear in the generated client.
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

    // --- generate_one / generate_inner (OUT_DIR-driven) -------------------
    //
    // Nextest runs each test in its own process, so mutating `OUT_DIR` here is
    // isolated and cannot race sibling tests.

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
    fn generate_one_missing_out_dir_errors() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: single-threaded per-process under nextest.
        unsafe { std::env::remove_var("OUT_DIR") };
        let dir = unique_tmp_dir("one_noout");
        let spec = dir.join("svc.openapi.json");
        fs::write(&spec, MINIMAL_30).unwrap();
        let err = generate_one(&spec, "svc", "tag", &[]).unwrap_err();
        assert!(
            format!("{err:#}").contains("OUT_DIR not set"),
            "expected OUT_DIR error: {err:#}"
        );
    }

    #[test]
    fn generate_one_writes_codegen_file() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let out_dir = unique_tmp_dir("one_out");
        let src_dir = unique_tmp_dir("one_src");
        let spec = src_dir.join("weird-name-1.2.3.json");
        fs::write(&spec, MINIMAL_30).unwrap();
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::set_var("OUT_DIR", &out_dir) };
        generate_one(&spec, "svc", "tag", &["/ping"]).expect("generate_one");
        let emitted = out_dir.join("svc_codegen.rs");
        let body = fs::read_to_string(&emitted).expect("codegen file written");
        assert!(body.contains("ping"), "emitted client missing op: {body}");
        assert!(body.contains("::plugin_toolkit::progenitor_client::"));
    }

    #[test]
    fn generate_inner_missing_out_dir_errors() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::remove_var("OUT_DIR") };
        let dir = unique_tmp_dir("inner_noout");
        let err = generate_inner(&dir, "tag", &[], CodegenOptions::default()).unwrap_err();
        assert!(
            format!("{err:#}").contains("OUT_DIR not set"),
            "expected OUT_DIR error: {err:#}"
        );
    }

    #[test]
    fn generate_all_scans_dir_and_skips_non_specs() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let specs_dir = unique_tmp_dir("all_specs");
        let out_dir = unique_tmp_dir("all_out");
        // Two recognized specs plus one file that is not a spec.
        fs::write(specs_dir.join("alpha.openapi.json"), MINIMAL_30).unwrap();
        fs::write(specs_dir.join("beta.openapi.json"), MINIMAL_30).unwrap();
        fs::write(specs_dir.join("README.md"), "not a spec").unwrap();
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::set_var("OUT_DIR", &out_dir) };
        generate_all(&specs_dir, "tag").expect("generate_all");
        assert!(out_dir.join("alpha_codegen.rs").is_file());
        assert!(out_dir.join("beta_codegen.rs").is_file());
        // The non-spec file produced no codegen output.
        assert!(!out_dir.join("README_codegen.rs").exists());
    }

    #[test]
    fn generate_selected_prunes_named_flavor_only() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::set_var("OUT_DIR", &out_dir) };
        generate_selected(&specs_dir, "tag", &[("svc", &["/keep"])]).expect("generate_selected");
        let body = fs::read_to_string(out_dir.join("svc_codegen.rs")).unwrap();
        assert!(body.contains("keep_op"), "kept op missing: {body}");
        assert!(!body.contains("drop_op"), "dropped op leaked: {body}");
    }

    #[test]
    fn generate_all_with_options_lenient_flags_run() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let specs_dir = unique_tmp_dir("opt_specs");
        let out_dir = unique_tmp_dir("opt_out");
        fs::write(specs_dir.join("svc.openapi.json"), MINIMAL_30).unwrap();
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::set_var("OUT_DIR", &out_dir) };
        let opts = CodegenOptions {
            lenient_booleans: true,
            lenient_numbers: true,
            ..Default::default()
        };
        generate_all_with_options(&specs_dir, "tag", opts).expect("generate_all_with_options");
        assert!(out_dir.join("svc_codegen.rs").is_file());
    }

    #[test]
    fn generate_inner_reports_missing_specs_dir() {
        let _env = OUT_DIR_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let out_dir = unique_tmp_dir("miss_out");
        // SAFETY: nextest isolates env per test process.
        unsafe { std::env::set_var("OUT_DIR", &out_dir) };
        let missing = out_dir.join("does_not_exist");
        let err = generate_inner(&missing, "tag", &[], CodegenOptions::default()).unwrap_err();
        assert!(
            format!("{err:#}").contains("read"),
            "expected read-dir error: {err:#}"
        );
    }

    #[test]
    fn inject_exec_unwrapper_returns_src_when_impl_absent() {
        let src = "no matching impl here".to_owned();
        let out = inject_exec_unwrapper(src.clone(), "my::unwrap", "tag", "flav");
        assert_eq!(out, src);
    }
}
