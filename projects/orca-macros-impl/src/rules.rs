use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::punctuated::Punctuated;
use syn::{Data, DeriveInput, Expr, Fields, Meta, MetaList, Token, Type};

use crate::plugin_struct::split_orca_metas;

pub(crate) struct FieldRules {
    access: TokenStream2,
    name: String,
    ty: Type,
    rules: Vec<Expr>,
}

pub(crate) struct DeclaredRules {
    fields: Vec<FieldRules>,
    object: Vec<Expr>,
}

fn exprs(list: &MetaList) -> syn::Result<Vec<Expr>> {
    Ok(list
        .parse_args_with(Punctuated::<Expr, Token![,]>::parse_terminated)?
        .into_iter()
        .collect())
}

pub(crate) fn take(input: &mut DeriveInput, object: &[MetaList]) -> syn::Result<DeclaredRules> {
    let mut object_rules = Vec::new();
    for list in object {
        object_rules.extend(exprs(list)?);
    }
    let mut fields = Vec::new();
    if let Data::Struct(data) = &mut input.data {
        let newtype = matches!(data.fields, Fields::Unnamed(_)) && data.fields.len() == 1;
        for (i, field) in data.fields.iter_mut().enumerate() {
            let mut rules = Vec::new();
            split_orca_metas(&mut field.attrs, |meta| match &meta {
                Meta::List(l) if l.path.is_ident("rules") => {
                    rules.extend(exprs(l)?);
                    Ok(None)
                }
                Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => Ok(Some(meta)),
            })?;
            let (access, name) = field.ident.as_ref().map_or_else(
                || {
                    let index = syn::Index::from(i);
                    (quote!(#index), i.to_string())
                },
                |ident| (quote!(#ident), ident.to_string()),
            );
            if newtype {
                rules.append(&mut object_rules);
            }
            fields.push(FieldRules {
                access,
                name,
                ty: field.ty.clone(),
                rules,
            });
        }
    }
    let field_names: Vec<(syn::Ident, Type)> = fields
        .iter()
        .filter_map(|f| {
            syn::parse_str::<syn::Ident>(&f.name)
                .ok()
                .map(|i| (i, f.ty.clone()))
        })
        .collect();
    let object = object_rules
        .into_iter()
        .map(|e| with_fields(e, &input.ident, &field_names))
        .collect();
    Ok(DeclaredRules { fields, object })
}

fn with_fields(expr: Expr, owner: &syn::Ident, fields: &[(syn::Ident, Type)]) -> Expr {
    let Expr::Call(call) = &expr else {
        return expr;
    };
    let named: Option<Vec<&(syn::Ident, Type)>> = call
        .args
        .iter()
        .map(|arg| {
            let Expr::Path(p) = arg else { return None };
            p.path
                .get_ident()
                .and_then(|i| fields.iter().find(|(f, _)| f == i))
        })
        .collect();
    let Some(named) = named.filter(|n| !n.is_empty()) else {
        return expr;
    };
    let contract = crate::crate_path("contract");
    let func = &call.func;
    let args = named.iter().map(|(ident, ty)| {
        let name = ident.to_string();
        let getter = format_ident!("__orca_rule_{ident}");
        quote! {{
            fn #getter(v: &#owner) -> &#ty { &v.#ident }
            #contract::rules::FieldRef::new(#name, #getter)
        }}
    });
    syn::parse_quote!(#func::new(#(#args),*))
}

fn option_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    if last.ident != "Option" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    let syn::GenericArgument::Type(inner) = args.args.first()? else {
        return None;
    };
    Some(inner)
}

pub(crate) fn validate_impl(input: &DeriveInput, declared: &DeclaredRules) -> TokenStream2 {
    let ident = &input.ident;
    let (generics, args, bounds) = input.generics.split_for_impl();
    let contract = crate::crate_path("contract");
    let checks = declared.fields.iter().map(|f| {
        let FieldRules {
            access,
            name,
            ty,
            rules,
        } = f;
        let body = quote! {
            #( #contract::rules::field(#name, v, &(#rules))?; )*
            (&#contract::rules::probe::ValidateProbe(v)).nested().map_err(|e| e.at(#name))?;
        };
        if option_inner(ty).is_some() {
            quote!(if let ::core::option::Option::Some(v) = &self.#access { #body })
        } else {
            quote!({ let v = &self.#access; #body })
        }
    });
    let object = &declared.object;
    let schema = declared
        .fields
        .iter()
        .filter(|f| !f.rules.is_empty())
        .map(|f| {
            let FieldRules {
                name, ty, rules, ..
            } = f;
            let target = option_inner(ty).unwrap_or(ty);
            quote! {
                #contract::rules::merge_property(
                    schema,
                    #name,
                    &{
                        let mut s = #contract::rules::Schema::default();
                        #( #contract::rules::Rule::<#target>::schema(&(#rules), &mut s); )*
                        s
                    },
                );
            }
        });
    let tuple_root = declared
        .fields
        .first()
        .filter(|f| declared.fields.len() == 1 && f.name == "0")
        .map(|f| {
            let FieldRules { ty, rules, .. } = f;
            quote! {
                let mut s = #contract::rules::Schema::default();
                #( #contract::rules::Rule::<#ty>::schema(&(#rules), &mut s); )*
                #contract::rules::merge_root(schema, &s);
            }
        });
    quote! {
        impl #generics #contract::rules::Validate for #ident #args #bounds {
            fn validate(&self) -> ::core::result::Result<(), #contract::rules::Invalid> {
                use #contract::rules::probe::*;
                #(#checks)*
                #( #contract::rules::Rule::<Self>::check(&(#object), self)?; )*
                ::core::result::Result::Ok(())
            }

            fn rules_schema(schema: &mut #contract::rules::Schema) {
                #(#schema)*
                #tuple_root
            }
        }
    }
}
