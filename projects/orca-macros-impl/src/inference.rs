use quote::format_ident;
use syn::{DeriveInput, Meta, Type, parse_quote};

use crate::plugin_struct::{named_fields_mut, split_orca_metas};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Override {
    #[default]
    None,
    Declared,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Off {
    Unique,
    Filterable,
    Searchable,
}

#[derive(Default)]
struct InferredOverrides {
    off: Vec<Off>,
    declared: Override,
}

impl InferredOverrides {
    fn is(&self, off: Off) -> bool {
        self.off.contains(&off)
    }
}

fn last_segment(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    path.path.segments.last().map(|s| s.ident.to_string())
}

fn camel(snake: &str) -> String {
    snake
        .split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

fn overrides(field: &mut syn::Field) -> syn::Result<InferredOverrides> {
    let mut out = InferredOverrides::default();
    split_orca_metas(&mut field.attrs, |meta| {
        match &meta {
            Meta::Path(p) if p.is_ident("not_unique") => out.off.push(Off::Unique),
            Meta::Path(p) if p.is_ident("not_filterable") => out.off.push(Off::Filterable),
            Meta::Path(p) if p.is_ident("not_searchable") => out.off.push(Off::Searchable),
            Meta::List(l) if l.path.is_ident("rules") => return Ok(Some(meta)),
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                out.declared = Override::Declared;
                return Ok(Some(meta));
            }
        }
        Ok(None)
    })?;
    Ok(out)
}

fn has_key(input: &mut DeriveInput) -> bool {
    named_fields_mut(input).any(|field| {
        field.attrs.iter().any(|a| {
            crate::plugin_struct::is_orca_field_attr(a)
                && a.meta
                    .require_list()
                    .ok()
                    .and_then(|l| crate::listing::nested(l).ok())
                    .is_some_and(|m| m.iter().any(|m| m.path().is_ident("key")))
        })
    })
}

pub(crate) fn infer(input: &mut DeriveInput, table_key: bool) -> syn::Result<Vec<String>> {
    let keyed = table_key || has_key(input);
    let mut inferred = Vec::new();
    let mut id_key = false;
    for field in named_fields_mut(input) {
        let over = overrides(field)?;
        let Some(ident) = field.ident.clone() else {
            continue;
        };
        if over.declared == Override::Declared {
            continue;
        }
        let name = ident.to_string();
        let ty = last_segment(&field.ty).unwrap_or_default();
        let metas: Vec<Meta> = match (name.as_str(), ty.as_str()) {
            ("id", "Id") if !keyed => {
                id_key = true;
                vec![parse_quote!(key)]
            }
            (_, "Id") if name.ends_with("_id") => {
                let target = format_ident!("{}", camel(name.trim_end_matches("_id")));
                vec![parse_quote!(references = #target)]
            }
            ("name" | "title" | "label", _) => {
                let mut m: Vec<Meta> = vec![parse_quote!(sort)];
                if name == "name" && id_key && !over.is(Off::Unique) {
                    m.push(parse_quote!(unique));
                } else if !over.is(Off::Filterable) {
                    m.push(parse_quote!(index));
                }
                if !over.is(Off::Searchable) {
                    m.push(parse_quote!(search));
                }
                m
            }
            ("created_at" | "updated_at", "Timestamp") => vec![parse_quote!(default = now)],
            (_, "bool") if !over.is(Off::Filterable) => vec![parse_quote!(index)],
            _ => Vec::new(),
        };
        if metas.is_empty() {
            continue;
        }
        let shown: Vec<String> = metas
            .iter()
            .map(|m| quote::ToTokens::to_token_stream(m).to_string())
            .collect();
        inferred.push(format!("`{name}`: {}", shown.join(", ")));
        field.attrs.push(parse_quote!(#[orca(#(#metas),*)]));
    }
    if !inferred.is_empty() {
        let doc = format!("Inferred: {}.", inferred.join("; "));
        input.attrs.push(parse_quote!(#[doc = ""]));
        input.attrs.push(parse_quote!(#[doc = #doc]));
    }
    Ok(inferred)
}

#[cfg(test)]
#[path = "inference_tests.rs"]
mod tests;
