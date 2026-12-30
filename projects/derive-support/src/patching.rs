use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprPath, Fields, Ident, LitChar, LitStr, Meta, MetaList,
    Token, Type, Visibility, parse_quote, punctuated::Punctuated,
};

use crate::listing::{ListType, derived, nested, option_inner};
use crate::plugin_struct::{OrcaStructFlag, PluginStructAttr, dependency_path, is_orca_field_attr};

#[derive(Debug, Clone)]
pub struct DraftType {
    pub list: ListType,
    pub defaulted: bool,
}

impl DraftType {
    pub fn parse(list: &MetaList) -> syn::Result<Self> {
        let mut defaulted = true;
        let mut kept = Vec::new();
        for meta in nested(list)? {
            if matches!(&meta, Meta::Path(path) if path.is_ident("no_default")) {
                defaulted = false;
            } else {
                kept.push(meta);
            }
        }
        Ok(Self {
            list: ListType::from_metas(list, kept)?,
            defaulted,
        })
    }
}

#[derive(Default)]
struct FieldOptions {
    clear_empty: bool,
    trim: bool,
    only: bool,
    description: Option<LitStr>,
    long: Option<LitStr>,
    value_name: Option<LitStr>,
    parse: Option<ExprPath>,
    value_delimiter: Option<LitChar>,
}

fn value<T: Parse>(input: ParseStream<'_>) -> syn::Result<T> {
    input.parse::<Token![=]>()?;
    input.parse()
}

impl Parse for FieldOptions {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut options = Self::default();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            match key.to_string().as_str() {
                "clear_empty" => options.clear_empty = true,
                "trim" => options.trim = true,
                "only" => options.only = true,
                "description" => options.description = Some(value(input)?),
                "long" => options.long = Some(value(input)?),
                "value_name" => options.value_name = Some(value(input)?),
                "parse" => options.parse = Some(value(input)?),
                "value_delimiter" => options.value_delimiter = Some(value(input)?),
                _ => {
                    return Err(syn::Error::new_spanned(
                        key,
                        "expected `clear_empty`, `trim`, `only`, `description`, `long`, `value_name`, `parse` or `value_delimiter`",
                    ));
                }
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(options)
    }
}

impl FieldOptions {
    fn arg(&self) -> TokenStream2 {
        let long = self
            .long
            .as_ref()
            .map_or_else(|| quote! { long }, |name| quote! { long = #name });
        let value_name = self.value_name.iter();
        let parse = self.parse.iter();
        let delimiter = self.value_delimiter.iter();
        quote! {
            #[arg(
                #long
                #( , value_name = #value_name )*
                #( , value_parser = #parse )*
                #( , value_delimiter = #delimiter )*
            )]
        }
    }
}

struct SpecField {
    ident: Ident,
    ty: Type,
    optional: bool,
    patch: Option<FieldOptions>,
    required: Option<FieldOptions>,
    default: Option<ExprPath>,
}

fn options(meta: &Meta) -> syn::Result<FieldOptions> {
    match meta {
        Meta::Path(_) => Ok(FieldOptions::default()),
        Meta::List(list) => list.parse_args(),
        Meta::NameValue(nv) => Err(syn::Error::new_spanned(
            nv,
            "write `patch` and `required` bare or as `key(...)`, never `key = value`",
        )),
    }
}

fn take_field(attrs: &mut Vec<Attribute>, field: &mut SpecField) -> syn::Result<()> {
    let mut kept: Vec<Attribute> = Vec::new();
    for attr in attrs.drain(..) {
        if !is_orca_field_attr(&attr) {
            kept.push(attr);
            continue;
        }
        let mut rest: Vec<Meta> = Vec::new();
        for meta in attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            if meta.path().is_ident("patch") {
                field.patch = Some(options(&meta)?);
            } else if meta.path().is_ident("required") {
                field.required = Some(options(&meta)?);
            } else if let Meta::NameValue(nv) = &meta
                && nv.path.is_ident("default")
                && let Expr::Path(path) = &nv.value
            {
                field.default = Some(path.clone());
            } else {
                rest.push(meta);
            }
        }
        if !rest.is_empty() {
            kept.push(parse_quote! { #[orca( #( #rest ),* )] });
        }
    }
    *attrs = kept;
    checked(field)
}

fn checked(field: &SpecField) -> syn::Result<()> {
    let refuse = |message: &str| Err(syn::Error::new_spanned(&field.ident, message));
    if field
        .patch
        .as_ref()
        .is_some_and(|p| p.clear_empty && !field.optional)
    {
        return refuse("`patch(clear_empty)` needs an `Option` field");
    }
    if field
        .required
        .as_ref()
        .is_some_and(|r| r.clear_empty || r.only)
    {
        return refuse("`required` takes `trim`, `description` and the clap keys only");
    }
    if field.patch.as_ref().is_some_and(|p| p.only) && field.required.is_none() {
        return refuse("`patch(only)` keeps a field out of the draft, so it needs `required`");
    }
    Ok(())
}

fn take(item: &mut DeriveInput) -> syn::Result<Vec<SpecField>> {
    let mut fields = Vec::new();
    if let Data::Struct(data) = &mut item.data
        && let Fields::Named(named) = &mut data.fields
    {
        for field in &mut named.named {
            if let Some(ident) = field.ident.clone() {
                let mut spec = SpecField {
                    ident,
                    optional: option_inner(&field.ty).is_some(),
                    ty: field.ty.clone(),
                    patch: None,
                    required: None,
                    default: None,
                };
                take_field(&mut field.attrs, &mut spec)?;
                fields.push(spec);
            }
        }
    }
    Ok(fields)
}

struct PatchTarget<'a> {
    attr: &'a PluginStructAttr,
    spec: &'a Ident,
    vis: &'a Visibility,
    krate: TokenStream2,
}

impl PatchTarget<'_> {
    fn declared(
        &self,
        kind: &ListType,
        flags: &[OrcaStructFlag],
        fields: &[TokenStream2],
    ) -> TokenStream2 {
        let (name, vis) = (&kind.name, self.vis);
        let item: DeriveInput = parse_quote! {
            #vis struct #name { #( #fields ),* }
        };
        derived(self.attr, flags, &kind.description, item)
    }

    fn flattened(&self, field: &str, ty: &Ident) -> TokenStream2 {
        let (field, vis) = (named(field), self.vis);
        quote! {
            #[command(flatten)]
            #[orca(flatten)]
            #vis #field: #ty
        }
    }

    fn changed(&self, field: &SpecField, options: &FieldOptions) -> TokenStream2 {
        let (ident, vis, ty) = (&field.ident, self.vis, &field.ty);
        let ty: Type = if field.optional {
            ty.clone()
        } else {
            parse_quote! { Option<#ty> }
        };
        let arg = options.arg();
        let description = options.description.iter();
        quote! {
            #arg
            #[orca(optional #( , description = #description )*)]
            #vis #ident: #ty
        }
    }

    fn needed(&self, field: &SpecField, options: &FieldOptions) -> TokenStream2 {
        let (ident, vis, ty) = (&field.ident, self.vis, &field.ty);
        let arg = options.arg();
        let description = options.description.iter();
        quote! {
            #arg
            #( #[orca(description = #description)] )*
            #vis #ident: #ty
        }
    }

    fn trimmed(&self, options: &FieldOptions, value: &TokenStream2) -> TokenStream2 {
        let krate = &self.krate;
        if options.trim {
            quote! { #krate::patch::Trim::trimmed(#value) }
        } else {
            value.clone()
        }
    }

    fn step(&self, field: &SpecField, options: &FieldOptions) -> TokenStream2 {
        let (ident, krate) = (&field.ident, &self.krate);
        let value = self.trimmed(options, &quote! { value });
        let assigned = match (field.optional, options.clear_empty) {
            (true, true) => quote! {
                if #krate::patch::Blank::is_blank(&value) {
                    ::core::option::Option::None
                } else {
                    ::core::option::Option::Some(#value)
                }
            },
            (true, false) => quote! { ::core::option::Option::Some(#value) },
            (false, _) => value,
        };
        quote! {
            if let ::core::option::Option::Some(value) = self.#ident {
                spec.#ident = #assigned;
            }
        }
    }

    fn applied(&self, owner: &Ident, fields: &[Patched<'_>], nested: Option<&str>) -> TokenStream2 {
        let (spec, krate) = (self.spec, &self.krate);
        let steps = fields
            .iter()
            .map(|(field, options)| self.step(field, options));
        let mut unset: Vec<TokenStream2> = fields
            .iter()
            .map(|(field, _)| {
                let ident = &field.ident;
                quote! { self.#ident.is_none() }
            })
            .collect();
        let inner = nested.map(named);
        unset.extend(
            inner
                .iter()
                .map(|field| quote! { #krate::api::IsEmpty::is_empty(&self.#field) }),
        );
        let applied = inner
            .iter()
            .map(|field| quote! { #krate::patch::Apply::apply(self.#field, spec); });
        quote! {
            impl #krate::patch::Apply<#spec> for #owner {
                fn apply(self, spec: &mut #spec) {
                    #( #steps )*
                    #( #applied )*
                }
            }

            impl #krate::api::IsEmpty for #owner {
                fn is_empty(&self) -> bool {
                    #( #unset )&&*
                }
            }
        }
    }
}

type Patched<'a> = (&'a SpecField, &'a FieldOptions);

const SETTINGS: &str = "settings";
const FIELDS: &str = "fields";

fn named(field: &str) -> Ident {
    Ident::new(field, proc_macro2::Span::call_site())
}

fn draft_items(
    target: &PatchTarget<'_>,
    kind: &DraftType,
    inner: &Ident,
    fields: &[SpecField],
) -> TokenStream2 {
    let mut declared: Vec<TokenStream2> = fields
        .iter()
        .filter_map(|f| f.required.as_ref().map(|r| target.needed(f, r)))
        .collect();
    declared.push(target.flattened(FIELDS, inner));
    let flags: &[OrcaStructFlag] = if kind.defaulted {
        &[OrcaStructFlag::Args]
    } else {
        &[OrcaStructFlag::Args, OrcaStructFlag::NoDefault]
    };
    let draft = target.declared(&kind.list, flags, &declared);
    if !kind.defaulted {
        return draft;
    }
    let (name, vis, spec, krate) = (&kind.list.name, target.vis, target.spec, &target.krate);
    let fields_ident = named(FIELDS);
    let inits = fields.iter().map(|f| {
        let ident = &f.ident;
        let value = if let Some(options) = &f.required {
            target.trimmed(options, &quote! { self.#ident })
        } else if let Some(path) = &f.default {
            quote! { #path() }
        } else {
            quote! { ::core::default::Default::default() }
        };
        quote! { #ident: #value }
    });
    quote! {
        #draft

        impl #name {
            #[must_use]
            #vis fn into_spec(self) -> #spec {
                let mut spec = #spec { #( #inits ),* };
                #krate::patch::Apply::apply(self.#fields_ident, &mut spec);
                spec
            }
        }
    }
}

fn unclaimed(attr: &PluginStructAttr, owner: &Ident, fields: &[SpecField]) -> syn::Result<()> {
    if let Some(field) = fields
        .iter()
        .find(|f| f.patch.is_some() || f.required.is_some())
    {
        return Err(syn::Error::new_spanned(
            &field.ident,
            "a field `patch` or `required` needs `patch(name = ..., description = ...)` on the item",
        ));
    }
    if attr.draft.is_some() || attr.settings.is_some() {
        return Err(syn::Error::new_spanned(
            owner,
            "`draft` and `settings` need an item `patch(...)`",
        ));
    }
    Ok(())
}

pub fn generate(attr: &PluginStructAttr, item: &mut DeriveInput) -> syn::Result<TokenStream2> {
    let fields = take(item)?;
    let Some(changes) = &attr.patch else {
        unclaimed(attr, &item.ident, &fields)?;
        return Ok(TokenStream2::new());
    };
    let target = PatchTarget {
        attr,
        spec: &item.ident,
        vis: &item.vis,
        krate: dependency_path(attr, "contract").path,
    };
    let (only, shared): (Vec<Patched<'_>>, Vec<Patched<'_>>) = fields
        .iter()
        .filter_map(|f| f.patch.as_ref().map(|p| (f, p)))
        .partition(|(_, p)| p.only);
    if shared.is_empty() {
        return Err(syn::Error::new_spanned(
            &changes.name,
            "a patch needs at least one `patch` field outside `only`",
        ));
    }
    let flags = [OrcaStructFlag::Args, OrcaStructFlag::Default];
    let fielded = |set: &[Patched<'_>]| -> Vec<TokenStream2> {
        set.iter().map(|(f, p)| target.changed(f, p)).collect()
    };
    let (items, inner) = match (&attr.settings, only.is_empty()) {
        (None, true) => (
            [
                target.declared(changes, &flags, &fielded(&shared)),
                target.applied(&changes.name, &shared, None),
            ]
            .into_iter()
            .collect::<TokenStream2>(),
            &changes.name,
        ),
        (Some(settings), false) => {
            let mut declared = fielded(&only);
            declared.push(target.flattened(SETTINGS, &settings.name));
            (
                [
                    target.declared(changes, &flags, &declared),
                    target.applied(&changes.name, &only, Some(SETTINGS)),
                    target.declared(settings, &flags, &fielded(&shared)),
                    target.applied(&settings.name, &shared, None),
                ]
                .into_iter()
                .collect(),
                &settings.name,
            )
        }
        (None, false) | (Some(_), true) => {
            return Err(syn::Error::new_spanned(
                &changes.name,
                "`settings(...)` on the item and `patch(only)` fields go together",
            ));
        }
    };
    let draft = attr
        .draft
        .as_ref()
        .map(|kind| draft_items(&target, kind, inner, &fields));
    Ok(quote! { #items #draft })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(attr: TokenStream2, item: TokenStream2) -> String {
        let attr: PluginStructAttr = syn::parse2(attr).unwrap();
        crate::plugin_struct::expand(&attr, syn::parse2(item).unwrap()).to_string()
    }

    #[test]
    fn a_patch_target_generates_changes_draft_and_their_impls() {
        let out = expanded(
            quote! {
                patch(name = ThingChanges, description = "Thing fields to set."),
                draft(name = ThingDraft, description = "A new thing.")
            },
            quote! {
                pub struct Thing {
                    #[orca(required(trim, description = "The name."))]
                    pub name: String,
                    #[orca(optional, patch(clear_empty, trim, description = "The note."))]
                    pub note: Option<String>,
                    #[orca(patch(value_delimiter = ','))]
                    pub ports: Vec<u16>,
                }
            },
        );
        assert!(!out.contains("compile_error"), "{out}");
        for want in [
            "pub struct ThingChanges",
            "pub note : Option < String >",
            "pub ports : Option < Vec < u16 > >",
            "value_delimiter = ','",
            "Apply < Thing > for ThingChanges",
            "IsEmpty for ThingChanges",
            "pub struct ThingDraft",
            "pub name : String",
            "fn into_spec (self) -> Thing",
            "Blank :: is_blank (& value)",
        ] {
            assert!(out.contains(want), "{want}: {out}");
        }
    }

    #[test]
    fn only_fields_need_item_settings() {
        let out = expanded(
            quote! { patch(name = ThingChanges, description = "Thing fields to set.") },
            quote! {
                pub struct Thing {
                    #[orca(required, patch(only))]
                    pub name: String,
                    #[orca(patch)]
                    pub size: u32,
                }
            },
        );
        assert!(out.contains("go together"), "{out}");
    }

    #[test]
    fn clear_empty_needs_an_option_and_patch_needs_the_item_key() {
        let cleared = expanded(
            quote! { patch(name = ThingChanges, description = "Thing fields to set.") },
            quote! {
                pub struct Thing {
                    #[orca(patch(clear_empty))]
                    pub size: u32,
                }
            },
        );
        assert!(cleared.contains("needs an `Option` field"), "{cleared}");
        let unclaimed = expanded(
            quote! {},
            quote! {
                pub struct Thing {
                    #[orca(patch)]
                    pub size: u32,
                }
            },
        );
        assert!(unclaimed.contains("on the item"), "{unclaimed}");
    }
}
