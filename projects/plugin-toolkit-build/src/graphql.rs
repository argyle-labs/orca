//! GraphQL codegen helper for plugin `build.rs` files.
//!
//! Walks `<schemas_dir>/<version>.introspection.json` + `<queries_dir>/*.graphql`
//! and emits one Rust module per version into `<OUT_DIR>/modules.rs`. The
//! plugin includes `modules.rs` from `src/lib.rs`.
//!
//! Plus top-level constants:
//! - `SUPPORTED_VERSIONS: &[(&str, &str)]` — `(version, module_ident)` pairs
//! - `SCHEMAS: &[(&str, &str)]` — `(version, schema_json_bytes)` pairs via
//!   `include_str!`, so the plugin can drift-check at runtime without I/O.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use graphql_client_codegen::{
    CodegenMode, GraphQLClientCodegenOptions, generate_module_token_stream,
};

/// Generate the versioned GraphQL client module tree.
///
/// `schemas_dir` must contain one or more `<version>.introspection.json`
/// files. `queries_dir` contains the `.graphql` query files run against
/// every schema version.
pub fn generate(schemas_dir: impl AsRef<Path>, queries_dir: impl AsRef<Path>) -> Result<()> {
    let schemas_dir = schemas_dir.as_ref();
    let queries_dir = queries_dir.as_ref();
    let out_dir = crate::cargo_out::out_dir("generate")?;
    let combined = render_modules(schemas_dir, queries_dir)?;
    let dest = out_dir.join("modules.rs");
    std::fs::write(&dest, combined).with_context(|| format!("write {}", dest.display()))?;
    Ok(())
}

pub(crate) fn render_modules(schemas_dir: &Path, queries_dir: &Path) -> Result<String> {
    crate::cargo_out::rerun_if_changed(schemas_dir)?;
    crate::cargo_out::rerun_if_changed(queries_dir)?;

    let query_files = collect_files(queries_dir, "graphql");
    for q in &query_files {
        crate::cargo_out::rerun_if_changed(q)?;
    }

    let versions = schema_versions(schemas_dir);
    if versions.is_empty() {
        anyhow::bail!("no schemas in {}", schemas_dir.display());
    }

    let mut combined = String::new();
    let mut supported: Vec<(String, String)> = Vec::new();
    for (version, schema_path) in &versions {
        crate::cargo_out::rerun_if_changed(schema_path)?;
        let module = format!("v{}", version.replace('.', "_"));
        let mut tokens = proc_macro2::TokenStream::new();
        for q in &query_files {
            tokens.extend(emit(q, schema_path)?);
        }
        _ = writeln!(combined, "pub mod {module} {{");
        combined.push_str("pub type BigInt = String;\n");
        combined.push_str("pub type PrefixedID = String;\n");
        combined.push_str("pub type DateTime = String;\n");
        combined.push_str("pub type JSON = ::plugin_toolkit::json::GraphqlValue;\n");
        combined.push_str("pub type Port = u16;\n");
        combined.push_str("pub type URL = String;\n");
        combined
            .push_str("#[allow(non_camel_case_types, unused_imports, dead_code, clippy::all)]\n");
        combined.push_str(
            "mod generated { use super::{BigInt, DateTime, JSON, Port, PrefixedID, URL};\n",
        );
        combined.push_str(&rewrite_codegen_paths(&tokens.to_string()));
        combined.push_str("}\npub use generated::*;\n");
        combined.push_str("}\n");
        supported.push((version.clone(), module));
    }

    combined.push_str("pub const SUPPORTED_VERSIONS: &[(&str, &str)] = &[");
    for (v, m) in &supported {
        _ = write!(combined, "(\"{v}\", \"{m}\"),");
    }
    combined.push_str("];\n");

    combined.push_str("pub const SCHEMAS: &[(&str, &str)] = &[");
    for (version, schema_path) in &versions {
        let escaped = schema_path.display().to_string().replace('\\', "\\\\");
        _ = write!(combined, "(\"{version}\", include_str!(\"{escaped}\")),");
    }
    combined.push_str("];\n");
    Ok(combined)
}

pub(crate) fn schema_versions(schemas_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut versions: Vec<(String, PathBuf)> = collect_files(schemas_dir, "json")
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().to_string();
            let stripped = name.strip_suffix(".introspection.json")?;
            Some((stripped.to_owned(), p))
        })
        .collect();
    versions.sort_by(|a, b| a.0.cmp(&b.0));
    versions
}

fn collect_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some(ext) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn emit(query_path: &Path, schema_path: &Path) -> Result<proc_macro2::TokenStream> {
    let mut opts = GraphQLClientCodegenOptions::new(CodegenMode::Cli);
    opts.set_module_visibility(syn::parse_quote!(pub));
    opts.set_response_derives("Debug,Clone".to_owned());
    opts.set_variables_derives("Debug,Clone".to_owned());
    generate_module_token_stream(query_path.to_path_buf(), schema_path, opts)
        .map_err(|e| anyhow::anyhow!("codegen {}: {e}", query_path.display()))
}

fn rewrite_codegen_paths(s: &str) -> String {
    let s = redirect_crate(s, "graphql_client");
    let s = redirect_crate(&s, "serde");
    anchor_serde_derives(&s)
}

const SERDE_CRATE_OPEN: &str = "# [serde (crate = \"";
const SERDE_CRATE_CLOSE: &str = "\")]";
const TOOLKIT_SERDE_CRATE: &str = "# [serde (crate = \"::plugin_toolkit::serde\")]";
const SERDE_DERIVES: [&str; 2] = [
    "# [derive (Serialize , Debug , Clone)]",
    "# [derive (Deserialize , Debug , Clone)]",
];

fn anchor_serde_derives(s: &str) -> String {
    SERDE_DERIVES
        .iter()
        .fold(rewrite_serde_crate(s), |s, derive| {
            with_toolkit_crate_after(&s, derive)
        })
}

fn rewrite_serde_crate(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((head, attr)) = rest.split_once(SERDE_CRATE_OPEN)
        && let Some((_, after)) = attr.split_once(SERDE_CRATE_CLOSE)
    {
        out.push_str(head);
        out.push_str(TOOLKIT_SERDE_CRATE);
        rest = after;
    }
    out.push_str(rest);
    out
}

fn with_toolkit_crate_after(s: &str, derive: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((head, after)) = rest.split_once(derive) {
        out.push_str(head);
        out.push_str(derive);
        if !after.trim_start().starts_with(TOOLKIT_SERDE_CRATE) {
            out.push(' ');
            out.push_str(TOOLKIT_SERDE_CRATE);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Rewrite every `<krate>::…` path in generated code to
/// `::plugin_toolkit::<krate>::…`.
///
/// `proc_macro2`'s `to_string()` renders `::` with surrounding spaces, so paths
/// appear as `serde ::` (bare) and `:: serde ::` (already-absolute). A sentinel
/// guards the absolute form so it is not double-prefixed into
/// `:: :: plugin_toolkit`. The trailing ` ::` in the match anchors on a path
/// segment boundary, so a sibling crate like `serde_json` (rendered
/// `serde_json ::`) never matches the `serde` rule.
fn redirect_crate(s: &str, krate: &str) -> String {
    let abs = format!(":: {krate} ::");
    let bare = format!("{krate} ::");
    let target = format!(":: plugin_toolkit :: {krate} ::");
    let sentinel = format!("\u{0}{krate}\u{0}");
    let s = s.replace(&abs, &sentinel);
    let s = s.replace(&bare, &target);
    s.replace(&sentinel, &target)
}

#[cfg(test)]
mod tests {
    use super::{SERDE_DERIVES, TOOLKIT_SERDE_CRATE, render_modules, rewrite_codegen_paths};
    use std::path::Path;

    fn crate_attrs(s: &str) -> usize {
        s.matches("# [serde (crate =").count()
    }

    #[test]
    fn a_codegen_emitted_serde_crate_is_rewritten_not_duplicated() {
        let generated = quote::quote! {
            #[derive(Deserialize, Debug, Clone)]
            #[serde(crate = ":: serde")]
            pub struct ResponseData { pub id: String }
            #[derive(Serialize, Debug, Clone)]
            #[serde(crate = ":: serde")]
            pub struct Variables;
        };
        let out = rewrite_codegen_paths(&generated.to_string());
        assert_eq!(crate_attrs(&out), 2, "{out}");
        assert_eq!(out.matches(TOOLKIT_SERDE_CRATE).count(), 2, "{out}");
        assert!(!out.contains("\":: serde\""), "{out}");
    }

    #[test]
    fn a_missing_serde_crate_is_added_once_per_derive() {
        let generated = quote::quote! {
            #[derive(Deserialize, Debug, Clone)]
            pub struct ResponseData { pub id: String }
            #[derive(Serialize, Debug, Clone)]
            pub struct Variables;
        };
        let out = rewrite_codegen_paths(&generated.to_string());
        assert_eq!(crate_attrs(&out), 2, "{out}");
        assert_eq!(out.matches(TOOLKIT_SERDE_CRATE).count(), 2, "{out}");
    }

    #[test]
    fn real_codegen_output_carries_one_toolkit_serde_crate_per_derive() -> anyhow::Result<()> {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/surface_table/graphql");
        let out = render_modules(&fixtures.join("schemas"), &fixtures.join("queries"))?;
        let derives: usize = SERDE_DERIVES.iter().map(|d| out.matches(d).count()).sum();
        assert!(derives > 0, "{out}");
        assert_eq!(crate_attrs(&out), derives, "{out}");
        assert_eq!(out.matches(TOOLKIT_SERDE_CRATE).count(), derives, "{out}");
        Ok(())
    }
}
