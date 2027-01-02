use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{Expr, ExprLit, Lit, LitStr};

pub mod boxed;
pub mod endpoint_resource;
pub mod endpoint_resource_attr;
pub mod endpoint_tool;
pub mod enum_strings;
pub mod inference;
pub mod listing;
pub mod object;
pub mod orca_error;
pub mod orca_route;
pub mod orca_seam;
pub mod patching;
pub mod plugin_struct;
pub mod replicated;
pub mod rules;
pub mod snake_aliases;
pub mod sql_row;
pub mod table_schema;
pub mod tool;
pub mod verb_shape;
mod view_hints;

#[must_use]
pub fn emit_inventory_submit(inventory: &TokenStream2, entry: &TokenStream2) -> TokenStream2 {
    quote!(#inventory::submit! { #entry })
}

#[must_use]
pub fn derived_tool_id(tool: &str) -> String {
    let hash = |seed: u64| {
        tool.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let hi = hash(0xcbf2_9ce4_8422_2325);
    let lo = hash(0x6c62_272e_07bb_0142);
    let hi = (hi & !0xf000) | 0x7000;
    let lo = (lo & !(0b11 << 62)) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        hi >> 32,
        (hi >> 16) & 0xffff,
        hi & 0xffff,
        lo >> 48,
        lo & 0xffff_ffff_ffff
    )
}

#[must_use]
pub fn is_canonical_uuidv7(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
        && b.get(14) == Some(&b'7')
        && matches!(b.get(19), Some(b'8' | b'9' | b'a' | b'b'))
}

pub fn lit_str(expr: &Expr) -> syn::Result<LitStr> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = expr
    {
        Ok(s.clone())
    } else {
        Err(syn::Error::new_spanned(expr, "expected string literal"))
    }
}

const TOOLKIT_LIB: &str = "plugin_toolkit";

const MACRO_ANCHORS: [(&str, &str); 2] = [("orca-plugin-toolkit", TOOLKIT_LIB), ("orca", "orca")];

#[must_use]
pub fn default_crate_path() -> syn::Path {
    let extern_name = calling_crate()
        .and_then(|caller| anchor_extern_name(&caller.manifest))
        .unwrap_or_else(|| TOOLKIT_LIB.to_owned());
    let ident = syn::Ident::new(&extern_name, Span::call_site());
    syn::parse_quote!(::#ident)
}

#[expect(
    clippy::disallowed_methods,
    reason = "proc-macro reads the cargo-provided CARGO_MANIFEST_DIR; utils::env would be a dependency cycle"
)]
fn calling_crate() -> Option<CallingCrate> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let dir = std::path::PathBuf::from(dir);
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    Some(CallingCrate {
        dir,
        manifest: text.parse().ok()?,
        crate_name: std::env::var("CARGO_CRATE_NAME").ok(),
    })
}

struct CallingCrate {
    dir: std::path::PathBuf,
    manifest: toml::Table,
    crate_name: Option<String>,
}

const _: &str = include_str!("../../../schema.lock");

pub(crate) struct SchemaLock {
    pub lock: toml::Table,
}

pub(crate) fn schema_lock() -> Option<SchemaLock> {
    let caller = calling_crate()?;
    let path = caller
        .dir
        .ancestors()
        .map(|dir| dir.join("schema.lock"))
        .find(|path| path.is_file())?;
    let lock = std::fs::read_to_string(path).ok()?.parse().ok()?;
    Some(SchemaLock { lock })
}

fn anchor_extern_name(manifest: &toml::Table) -> Option<String> {
    let package = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str);
    let dependencies = normal_dependencies(manifest);
    MACRO_ANCHORS.iter().find_map(|&(anchor, lib)| {
        if package == Some(anchor) {
            return Some(lib.to_owned());
        }
        dependencies
            .iter()
            .find(|(key, spec)| depends_on(key, spec, anchor))
            .map(|(key, _)| {
                if key.as_str() == anchor {
                    lib.to_owned()
                } else {
                    key.replace('-', "_")
                }
            })
    })
}

const DATA_ANCHORS: [(&str, &str, &[&str]); 3] = [
    (
        "orca-plugin-toolkit",
        TOOLKIT_LIB,
        &[
            "serde",
            "schemars",
            "clap",
            "utils",
            "contract",
            "tool_registry",
            "inventory",
        ],
    ),
    (
        "orca",
        "orca",
        &[
            "serde",
            "schemars",
            "clap",
            "utils",
            "contract",
            "tool_registry",
            "inventory",
        ],
    ),
    ("orca-utils", "utils", &["serde", "schemars", "clap"]),
];

#[derive(Debug, PartialEq, Eq)]
pub enum DataPath {
    Direct,
    Local,
    Reexport(String),
}

#[must_use]
pub fn data_dependency_path(dependency: &str) -> DataPath {
    calling_crate().map_or_else(
        || DataPath::Reexport(TOOLKIT_LIB.to_owned()),
        |caller| data_path_in(&caller.manifest, caller.crate_name.as_deref(), dependency),
    )
}

#[must_use]
pub fn clap_scope_anchor() -> Option<&'static str> {
    let caller = calling_crate()?;
    let dependencies = unconditional_dependencies(&caller.manifest);
    [
        ("orca", "orca"),
        ("orca-plugin-toolkit", TOOLKIT_LIB),
        ("orca-utils", "utils"),
    ]
    .into_iter()
    .find(|&(anchor, _)| {
        dependencies
            .iter()
            .any(|(key, spec)| depends_on(key, spec, anchor))
    })
    .map(|(_, lib)| lib)
}

#[must_use]
pub fn depends_directly(dependency: &str) -> bool {
    calling_crate().is_some_and(|caller| {
        unconditional_dependencies(&caller.manifest)
            .iter()
            .any(|(key, _)| key.as_str() == dependency)
    })
}

fn data_path_in(manifest: &toml::Table, crate_name: Option<&str>, dependency: &str) -> DataPath {
    let package = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str);
    let package_lib =
        package.map(|name| name.strip_prefix("orca-").unwrap_or(name).replace('-', "_"));
    if package_lib.as_deref() == Some(dependency) {
        return if crate_name == Some(dependency) {
            DataPath::Local
        } else {
            DataPath::Direct
        };
    }
    let dependencies = unconditional_dependencies(manifest);
    let direct = dependencies.iter().any(|(key, spec)| {
        let package = spec
            .get("package")
            .and_then(toml::Value::as_str)
            .unwrap_or(key);
        key.replace('-', "_") == dependency
            && package
                .strip_prefix("orca-")
                .unwrap_or(package)
                .replace('-', "_")
                == dependency
    });
    let is_anchor = DATA_ANCHORS
        .iter()
        .any(|&(anchor, _, _)| package == Some(anchor));
    if is_anchor && direct {
        return DataPath::Direct;
    }
    let anchored = DATA_ANCHORS
        .iter()
        .filter(|(_, _, provides)| provides.contains(&dependency))
        .find_map(|&(anchor, lib, _)| {
            if package == Some(anchor) {
                return Some(lib.to_owned());
            }
            dependencies
                .iter()
                .find(|(key, spec)| depends_on(key, spec, anchor))
                .map(|(key, _)| {
                    if key.as_str() == anchor {
                        lib.to_owned()
                    } else {
                        key.replace('-', "_")
                    }
                })
        });
    match anchored {
        Some(lib) => DataPath::Reexport(lib),
        None if direct => DataPath::Direct,
        None => DataPath::Reexport(TOOLKIT_LIB.to_owned()),
    }
}

#[must_use]
pub fn base_name(name: &str) -> &str {
    ["Seam", "Row", "Entry"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix).filter(|base| !base.is_empty()))
        .unwrap_or(name)
}

#[must_use]
pub fn seam_home() -> TokenStream2 {
    let contract = crate_path("contract");
    quote!(#contract::seam)
}

#[must_use]
pub fn macros_path() -> TokenStream2 {
    let direct = calling_crate().is_some_and(|caller| {
        normal_dependencies(&caller.manifest)
            .iter()
            .any(|(key, spec)| depends_on(key, spec, "orca-macros"))
    });
    if direct {
        quote!(::orca_macros)
    } else {
        quote!(::orca)
    }
}

#[must_use]
pub fn crate_path(dependency: &str) -> TokenStream2 {
    let ident = syn::Ident::new(dependency, Span::call_site());
    match data_dependency_path(dependency) {
        DataPath::Direct => quote!(::#ident),
        DataPath::Local => quote!(crate),
        DataPath::Reexport(lib) => {
            let lib = syn::Ident::new(&lib, Span::call_site());
            quote!(::#lib::#ident)
        }
    }
}

#[must_use]
pub fn table_db_path() -> TokenStream2 {
    let declared = calling_crate().is_some_and(|caller| {
        caller
            .manifest
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .is_some_and(|deps| {
                deps.iter()
                    .any(|(key, spec)| key == "db" && depends_on(key, spec, "orca-db"))
            })
    });
    if declared {
        quote!(::db)
    } else {
        crate_path("db")
    }
}

#[must_use]
pub fn enum_str_home() -> Option<syn::Path> {
    let caller = calling_crate()?;
    let package = caller
        .manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str);
    if package == Some("orca-plugin-abi") {
        return Some(if caller.crate_name.as_deref() == Some("plugin_abi") {
            syn::parse_quote!(crate)
        } else {
            syn::parse_quote!(::plugin_abi)
        });
    }
    let dependencies = unconditional_dependencies(&caller.manifest);
    let key_of = |anchor: &str| {
        dependencies
            .iter()
            .find(|(key, spec)| depends_on(key, spec, anchor))
            .map(|(key, _)| key.replace('-', "_"))
    };
    let reaches_utils = ["orca-utils", "orca", "orca-plugin-toolkit"]
        .iter()
        .any(|anchor| key_of(anchor).is_some());
    let abi = key_of("orca-plugin-abi").filter(|_| !reaches_utils)?;
    let ident = syn::Ident::new(&abi, Span::call_site());
    Some(syn::parse_quote!(::#ident))
}

fn normal_dependencies(manifest: &toml::Table) -> Vec<(&String, &toml::Value)> {
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values());
    std::iter::once(manifest.get("dependencies"))
        .chain(targets.map(|target| target.get("dependencies")))
        .flatten()
        .filter_map(toml::Value::as_table)
        .flat_map(|table| table.iter())
        .collect()
}

fn unconditional_dependencies(manifest: &toml::Table) -> Vec<(&String, &toml::Value)> {
    manifest
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|table| table.iter())
        .filter(|(_, spec)| spec.get("optional").and_then(toml::Value::as_bool) != Some(true))
        .collect()
}

fn depends_on(key: &str, spec: &toml::Value, anchor: &str) -> bool {
    let package = spec
        .get("package")
        .and_then(toml::Value::as_str)
        .unwrap_or(key);
    package == anchor || Some(package) == anchor.strip_prefix("orca-")
}

pub fn parse_path(expr: &Expr) -> syn::Result<syn::Path> {
    if let Expr::Path(p) = expr {
        Ok(p.path.clone())
    } else {
        Err(syn::Error::new_spanned(
            expr,
            "expected a path (e.g. `::plugin_toolkit` or `::orca`)",
        ))
    }
}

#[must_use]
pub fn is_doc_comment(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("doc") && matches!(attr.meta, syn::Meta::NameValue(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn derived_crud_tool_ids_are_stable_canonical_uuidv7s() {
        let id = derived_tool_id("nfs.create");
        assert!(is_canonical_uuidv7(&id), "{id}");
        assert_eq!(id, derived_tool_id("nfs.create"));
        assert_ne!(id, derived_tool_id("nfs.update"));
    }

    fn extern_name_for(manifest: &str) -> Option<String> {
        anchor_extern_name(&manifest.parse().unwrap())
    }

    #[test]
    fn the_toolkit_wins_over_facade() {
        let manifest =
            "[dependencies]\norca = { workspace = true }\nplugin-toolkit = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("plugin_toolkit"));
    }

    #[test]
    fn a_core_crate_on_facade_gets_facade() {
        let manifest = "[dependencies]\norca = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("orca"));
    }

    #[test]
    fn dev_dependencies_are_ignored() {
        let manifest = "[dependencies]\norca = { workspace = true }\n[dev-dependencies]\nplugin-toolkit = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("orca"));
    }

    #[test]
    fn a_published_package_name_maps_to_its_lib_name() {
        let manifest = "[dependencies]\norca-plugin-toolkit = \"1\"\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("plugin_toolkit"));
    }

    #[test]
    fn a_renamed_dependency_keeps_its_key() {
        let manifest = "[target.'cfg(unix)'.dependencies]\ntk = { package = \"orca-plugin-toolkit\", version = \"1\" }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("tk"));
    }

    #[test]
    fn the_anchor_itself_names_its_own_lib_for_tests_and_doctests() {
        let manifest = "[package]\nname = \"orca\"\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("orca"));
    }

    #[test]
    fn a_renamed_direct_dependency_is_not_direct() {
        let manifest: toml::Table = "[dependencies]\nserde = { package = \"serde_core\" }\n"
            .parse()
            .unwrap();
        let deps = normal_dependencies(&manifest);
        assert!(
            !deps
                .iter()
                .any(|(k, s)| k.as_str() == "serde" && depends_on(k, s, "serde"))
        );
    }

    #[test]
    fn lit_str_accepts_string_literal() {
        let expr: Expr = parse_quote!("hello");
        assert_eq!(lit_str(&expr).unwrap().value(), "hello");
    }

    #[test]
    fn lit_str_rejects_non_string_literal() {
        let expr: Expr = parse_quote!(42);
        assert!(lit_str(&expr).is_err());
    }

    #[test]
    fn the_data_anchor_ignores_optional_and_target_dependencies() {
        let optional: toml::Table =
            "[dependencies]\nserde = { workspace = true }\nutils = { workspace = true, optional = true }\n"
                .parse()
                .unwrap();
        assert_eq!(data_path_in(&optional, None, "serde"), DataPath::Direct);
        let targeted: toml::Table = "[dependencies]\nserde = { workspace = true }\n[target.'cfg(unix)'.dependencies]\nutils = { workspace = true }\n"
            .parse()
            .unwrap();
        assert_eq!(data_path_in(&targeted, None, "serde"), DataPath::Direct);
        let anchored: toml::Table =
            "[dependencies]\nserde = { workspace = true }\nutils = { workspace = true }\n"
                .parse()
                .unwrap();
        assert_eq!(
            data_path_in(&anchored, None, "serde"),
            DataPath::Reexport("utils".to_owned())
        );
    }

    #[test]
    fn only_a_crate_lib_names_itself_locally() {
        let contract: toml::Table = "[package]\nname = \"orca-contract\"\n".parse().unwrap();
        assert_eq!(
            data_path_in(&contract, Some("contract"), "contract"),
            DataPath::Local
        );
        assert_eq!(
            data_path_in(&contract, Some("network_tests"), "contract"),
            DataPath::Direct
        );
        assert_eq!(
            data_path_in(&contract, Some("contract"), "serde"),
            DataPath::Reexport("plugin_toolkit".to_owned())
        );
    }
}
