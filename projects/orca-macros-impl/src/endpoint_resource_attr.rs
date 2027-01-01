use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{
    Expr, ExprLit, Fields, Ident, ItemStruct, Lit, LitStr, MetaNameValue, Token,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

use crate::endpoint_resource::{
    EndpointField, EndpointResource, parse_column_default, unwrap_option,
};
use crate::replicated::{ConsistentAttr, DeleteAttr};

pub(crate) struct EndpointResourceAttr {
    pub(crate) plugin: LitStr,
    pub(crate) table: Option<String>,
    pub(crate) crate_path: syn::Path,
    pub(crate) lww: Option<String>,
    pub(crate) consistent: ConsistentOptions,
    pub(crate) skip: std::collections::HashSet<String>,
    pub(crate) peer_writable: Vec<String>,
}

#[derive(Default)]
pub(crate) struct ConsistentOptions {
    delete: Option<DeleteAttr>,
    on_apply: Option<syn::Path>,
    verify: Option<syn::Path>,
    admit: Option<syn::Path>,
}

impl ConsistentOptions {
    fn set(&mut self, key: &str, value: &Expr) -> syn::Result<bool> {
        match key {
            "consistent" => self.delete = Some(DeleteAttr::parse(value)?),
            "on_apply" => self.on_apply = Some(crate::parse_path(value)?),
            "verify" => self.verify = Some(crate::parse_path(value)?),
            "admit" => self.admit = Some(crate::parse_path(value)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn into_attr(
        self,
        table: &str,
        fields: &[EndpointField],
        crate_path: &syn::Path,
    ) -> Option<ConsistentAttr> {
        let delete = self.delete?;
        Some(ConsistentAttr {
            table: table.to_owned(),
            key: vec!["name".to_owned()],
            mutable: fields
                .iter()
                .map(|f| f.name.to_string())
                .chain(["routes".to_owned(), "enabled".to_owned()])
                .collect(),
            unique: Vec::new(),
            local_table: None,
            local: Vec::new(),
            on_apply: self.on_apply,
            verify: self.verify,
            admit: self.admit,
            delete,
            expires: None,
            node_only_read: false,
            crate_path: crate_path.clone(),
        })
    }
}

impl Parse for EndpointResourceAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let items = Punctuated::<MetaNameValue, Token![,]>::parse_terminated(input)?;
        let mut plugin = None;
        let mut table = None;
        let mut crate_path: Option<syn::Path> = None;
        let mut lww = None;
        let mut consistent = ConsistentOptions::default();
        let mut skip: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut peer_writable = Vec::new();
        for nv in items {
            let key = nv
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            if key == "crate" {
                let Expr::Path(p) = &nv.value else {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "expected a path (e.g. `::plugin_toolkit` or `::orca`)",
                    ));
                };
                crate_path = Some(p.path.clone());
                continue;
            }
            if consistent.set(&key, &nv.value)? {
                continue;
            }
            let Expr::Lit(ExprLit {
                lit: Lit::Str(val), ..
            }) = &nv.value
            else {
                return Err(syn::Error::new_spanned(
                    &nv.value,
                    "expected string literal",
                ));
            };
            let val = val.clone();
            match key.as_str() {
                "plugin" => plugin = Some(val),
                "table" => table = Some(val.value()),
                "lww" => lww = Some(val.value()),
                "skip" => skip = crate::endpoint_resource::parse_skip(&val.value()),
                "peer_writable" => {
                    peer_writable = crate::endpoint_resource::parse_skip(&val.value())
                        .into_iter()
                        .collect();
                    peer_writable.sort();
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!(
                            "unknown key `{other}`; expected: plugin, table, consistent, on_apply, verify, admit, lww, skip, peer_writable, crate"
                        ),
                    ));
                }
            }
        }
        if consistent.delete.is_some() && (lww.is_some() || table.is_none()) {
            return Err(syn::Error::new(
                Span::call_site(),
                "`consistent` needs its own `table` and replaces `lww`",
            ));
        }
        Ok(Self {
            plugin: plugin
                .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `plugin = \"...\"`"))?,
            table,
            crate_path: crate_path.unwrap_or_else(crate::default_crate_path),
            lww,
            consistent,
            skip,
            peer_writable,
        })
    }
}

pub(crate) fn expand(attr: EndpointResourceAttr, item: &ItemStruct) -> syn::Result<TokenStream2> {
    let named = match &item.fields {
        Fields::Named(n) => &n.named,
        Fields::Unnamed(_) | Fields::Unit => {
            return Err(syn::Error::new_spanned(
                &item.ident,
                "#[orca::object(table(...))] requires a struct with named fields",
            ));
        }
    };

    let data_fields = named.iter().filter(|f| {
        let n = f
            .ident
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        n != "name" && n != "routes" && n != "enabled"
    });

    let mut endpoint_fields: Vec<EndpointField> = Vec::new();
    for f in data_fields {
        let name: Ident = f
            .ident
            .clone()
            .ok_or_else(|| syn::Error::new_spanned(f, "expected named field"))?;
        let mut secret = false;
        let mut column_default = None;
        for a in &f.attrs {
            if a.path().is_ident("secret") {
                secret = true;
            } else if a.path().is_ident("column_default") {
                column_default = Some(parse_column_default(a)?);
            } else if !a.path().is_ident("doc") && !a.path().is_ident("allow") {
                return Err(syn::Error::new_spanned(
                    a,
                    "only `#[secret]`, `#[column_default]` and `#[doc]` are recognised on endpoint_resource fields",
                ));
            }
        }
        let (optional, ty) = unwrap_option(f.ty.clone());
        endpoint_fields.push(EndpointField {
            secret,
            column_default,
            optional,
            name,
            ty,
        });
    }

    let shared = attr.table.is_none();
    let table = attr.table.unwrap_or_else(|| "endpoints".to_owned());

    let consistent = attr
        .consistent
        .into_attr(&table, &endpoint_fields, &attr.crate_path);
    let resource = EndpointResource {
        plugin: attr.plugin,
        table,
        fields: endpoint_fields,
        crate_path: attr.crate_path,
        lww: attr.lww,
        consistent,
        shared,
        skip: attr.skip,
        peer_writable: attr.peer_writable,
        base: crate::base_name(&item.ident.to_string()).to_owned(),
    };

    let struct_ident = &item.ident;
    let row = quote::format_ident!("{}Row", resource.base);
    let alias = if *struct_ident == row {
        quote! {}
    } else {
        quote! { pub type #struct_ident = #row; }
    };

    let expanded = crate::endpoint_resource::expand(&resource)?;
    Ok(quote! { #expanded #alias })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(attr: TokenStream2) -> syn::Result<String> {
        let attr: EndpointResourceAttr = syn::parse2(attr)?;
        let item: ItemStruct = syn::parse2(quote! {
            pub struct PiholeRow { pub name: String, pub url: String, pub routes: Routes, pub enabled: bool }
        })?;
        expand(attr, &item).map(|out| out.to_string())
    }

    #[test]
    fn consistent_registers_a_raft_table_instead_of_lww() -> syn::Result<()> {
        let out = expanded(quote! {
            plugin = "pihole", table = "pihole_endpoints", crate = ::orca, consistent = "verified", on_apply = applied
        })?;
        assert!(!out.contains("ReplicatedRegistration"), "{out}");
        for want in [
            "ConsistentTable",
            "key : & [\"name\"]",
            "columns : & [\"name\" , \"url\" , \"routes\" , \"enabled\" , \"created_at\"]",
            "mutable : & [\"url\" , \"routes\" , \"enabled\"]",
            "on_apply : :: std :: option :: Option :: Some (applied)",
            "DeletePolicy :: Verified",
        ] {
            assert!(out.contains(want), "{want}: {out}");
        }
        Ok(())
    }

    #[test]
    fn consistent_needs_its_own_table_and_excludes_lww() {
        for attr in [
            quote! { plugin = "pihole", consistent = "verified" },
            quote! { plugin = "pihole", table = "t", lww = "updated_at", consistent = "verified" },
        ] {
            assert!(syn::parse2::<EndpointResourceAttr>(attr).is_err());
        }
    }
}
