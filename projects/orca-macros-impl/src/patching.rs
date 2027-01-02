use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::parse::{Parse, ParseStream};
use syn::{
    Attribute, DeriveInput, ExprPath, Ident, LitChar, LitStr, Meta, MetaList, Token, Type,
    Visibility, parse_quote,
};

use crate::listing::{ListType, derived, nested, option_inner};
use crate::plugin_struct::{
    OrcaStructFlag, PluginStructAttr, dependency_path, named_fields_mut, split_orca_metas,
};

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

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum BlankValue {
    #[default]
    Keep,
    Clear,
    Null,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum PatchWhitespace {
    #[default]
    Keep,
    Trim,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum PatchPresence {
    #[default]
    Spec,
    ChangesOnly,
}

#[derive(Default)]
struct FieldOptions {
    blank: BlankValue,
    whitespace: PatchWhitespace,
    presence: PatchPresence,
    description: Option<LitStr>,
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
                "clear_empty" => options.blank = BlankValue::Clear,
                "clear" => options.blank = BlankValue::Null,
                "trim" => options.whitespace = PatchWhitespace::Trim,
                "only" => options.presence = PatchPresence::ChangesOnly,
                "description" => options.description = Some(value(input)?),
                "parse" => options.parse = Some(value(input)?),
                "value_delimiter" => options.value_delimiter = Some(value(input)?),
                _ => {
                    return Err(syn::Error::new_spanned(
                        key,
                        "expected `clear`, `clear_empty`, `trim`, `only`, `description`, `parse` or `value_delimiter`",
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
        let parse = self.parse.iter();
        let delimiter = self.value_delimiter.iter();
        quote! {
            #[arg(
                long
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
    reference: Vec<Attribute>,
}

const REFERENCE: &str = "x-orca-ref";

fn names_reference(attr: &Attribute) -> bool {
    attr.path().is_ident("schemars") && attr.to_token_stream().to_string().contains(REFERENCE)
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

fn take_field(field: &mut syn::Field, spec: &mut SpecField) -> syn::Result<()> {
    let mut own = None;
    split_orca_metas(&mut field.attrs, |meta| {
        if meta.path().is_ident("patch") {
            spec.patch = Some(options(&meta)?);
        } else if meta.path().is_ident("required") {
            spec.required = Some(options(&meta)?);
        } else {
            if let Meta::NameValue(nv) = &meta
                && nv.path.is_ident("description")
            {
                own = Some(crate::lit_str(&nv.value)?);
            }
            return Ok(Some(meta));
        }
        Ok(None)
    })?;
    if let Some(required) = &mut spec.required
        && required.description.is_none()
    {
        required.description = own;
    }
    checked(spec)
}

fn checked(field: &SpecField) -> syn::Result<()> {
    let refuse = |message: &str| Err(syn::Error::new_spanned(&field.ident, message));
    if field
        .patch
        .as_ref()
        .is_some_and(|p| p.blank != BlankValue::Keep && !field.optional)
    {
        return refuse("`patch(clear)` and `patch(clear_empty)` need an `Option` field");
    }
    if field
        .required
        .as_ref()
        .is_some_and(|r| r.blank == BlankValue::Clear || r.presence == PatchPresence::ChangesOnly)
    {
        return refuse("`required` takes `trim`, `description` and the clap keys only");
    }
    if field
        .patch
        .as_ref()
        .is_some_and(|p| p.presence == PatchPresence::ChangesOnly)
        && field.required.is_none()
    {
        return refuse("`patch(only)` keeps a field out of the draft, so it needs `required`");
    }
    Ok(())
}

fn take(item: &mut DeriveInput) -> syn::Result<Vec<SpecField>> {
    let mut fields = Vec::new();
    for field in named_fields_mut(item) {
        if let Some(ident) = field.ident.clone() {
            let mut spec = SpecField {
                ident,
                optional: option_inner(&field.ty).is_some(),
                ty: field.ty.clone(),
                patch: None,
                required: None,
                reference: field
                    .attrs
                    .iter()
                    .filter(|attr| names_reference(attr))
                    .cloned()
                    .collect(),
            };
            take_field(field, &mut spec)?;
            fields.push(spec);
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

    fn field_tokens(
        &self,
        field: &SpecField,
        options: &FieldOptions,
        optional: bool,
    ) -> TokenStream2 {
        let (ident, vis, ty) = (&field.ident, self.vis, &field.ty);
        let reference = &field.reference;
        let krate = &self.krate;
        let nulled = optional && options.blank == BlankValue::Null;
        let ty: Type = match option_inner(ty).filter(|_| nulled) {
            Some(inner) => parse_quote! { Option<#krate::patch::Cleared<#inner>> },
            None if optional && !field.optional => parse_quote! { Option<#ty> },
            None => ty.clone(),
        };
        let arg = options.arg();
        let mut orca: Vec<TokenStream2> = Vec::new();
        if optional {
            orca.push(quote! { optional });
        }
        if nulled {
            let present = format!("{krate}::patch::present").replace(' ', "");
            orca.push(quote! { deserialize_with = #present });
        }
        orca.extend(
            options
                .description
                .iter()
                .map(|d| quote! { description = #d }),
        );
        let orca_attr = (!orca.is_empty()).then(|| quote! { #[orca( #( #orca ),* )] });
        quote! {
            #arg
            #orca_attr
            #( #reference )*
            #vis #ident: #ty
        }
    }

    fn trimmed(&self, options: &FieldOptions, value: &TokenStream2) -> TokenStream2 {
        let krate = &self.krate;
        match options.whitespace {
            PatchWhitespace::Trim => quote! { #krate::patch::Trim::trimmed(#value) },
            PatchWhitespace::Keep => value.clone(),
        }
    }

    fn step(&self, field: &SpecField, options: &FieldOptions) -> TokenStream2 {
        let (ident, krate) = (&field.ident, &self.krate);
        let value = self.trimmed(options, &quote! { value });
        let assigned = match (field.optional, options.blank) {
            (true, BlankValue::Clear) => quote! {
                if #krate::patch::Blank::is_blank(&value) {
                    ::core::option::Option::None
                } else {
                    ::core::option::Option::Some(#value)
                }
            },
            (true, BlankValue::Keep) => quote! { ::core::option::Option::Some(#value) },
            (_, BlankValue::Null) => quote! { #krate::patch::Cleared::into_option(value) },
            (false, BlankValue::Keep | BlankValue::Clear) => value,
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
        .filter_map(|f| {
            f.required
                .as_ref()
                .map(|r| target.field_tokens(f, r, false))
        })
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
        let value = f.required.as_ref().map_or_else(
            || quote! { ::core::default::Default::default() },
            |options| target.trimmed(options, &quote! { self.#ident }),
        );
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
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &item.generics,
            "a patch target cannot be generic",
        ));
    }
    let target = PatchTarget {
        attr,
        spec: &item.ident,
        vis: &item.vis,
        krate: dependency_path(attr, "contract").path,
    };
    let (only, shared): (Vec<Patched<'_>>, Vec<Patched<'_>>) = fields
        .iter()
        .filter_map(|f| f.patch.as_ref().map(|p| (f, p)))
        .partition(|(_, p)| p.presence == PatchPresence::ChangesOnly);
    if shared.is_empty() {
        return Err(syn::Error::new_spanned(
            &changes.name,
            "a patch needs at least one `patch` field outside `only`",
        ));
    }
    let flags = [OrcaStructFlag::Args, OrcaStructFlag::Default];
    let fielded = |set: &[Patched<'_>]| -> Vec<TokenStream2> {
        set.iter()
            .map(|(f, p)| target.field_tokens(f, p, true))
            .collect()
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
        let attr = crate::plugin_struct::tests::in_toolkit(&attr);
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
    fn a_clear_field_takes_null_to_clear_it() {
        let out = expanded(
            quote! { patch(name = ThingChanges, description = "Thing fields to set.") },
            quote! {
                pub struct Thing {
                    #[orca(optional, patch(clear))]
                    pub note: Option<u16>,
                }
            },
        );
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("patch :: Cleared < u16 > >"), "{out}");
        assert!(out.contains("patch::present"), "{out}");
    }

    #[test]
    fn required_falls_back_to_the_field_description() {
        let out = expanded(
            quote! {
                patch(name = ThingChanges, description = "Thing fields to set."),
                draft(name = ThingDraft, description = "A new thing.")
            },
            quote! {
                pub struct Thing {
                    #[orca(description = "The name.", required)]
                    pub name: String,
                    #[orca(patch)]
                    pub size: u32,
                }
            },
        );
        assert_eq!(
            out.matches("description = \"The name.\"").count(),
            2,
            "{out}"
        );
    }

    #[test]
    fn a_generic_patch_target_is_refused() {
        let out = expanded(
            quote! { patch(name = ThingChanges, description = "Thing fields to set.") },
            quote! {
                pub struct Thing<T> {
                    #[orca(patch)]
                    pub size: T,
                }
            },
        );
        assert!(out.contains("cannot be generic"), "{out}");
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
        assert!(cleared.contains("need an `Option` field"), "{cleared}");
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
