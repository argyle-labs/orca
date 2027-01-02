use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{
    Attribute, DeriveInput, Expr, GenericArgument, Ident, LitStr, Meta, MetaList, Path,
    PathArguments, Token, Type, Visibility, parse_quote, punctuated::Punctuated,
};

use crate::plugin_struct::{
    OrcaStructFlag, PluginStructAttr, dependency_path, expand, named_fields_mut, split_orca_metas,
};

#[derive(Debug, Clone)]
pub struct ListType {
    pub name: Ident,
    pub description: LitStr,
}

impl ListType {
    pub fn parse(list: &MetaList) -> syn::Result<Self> {
        Self::from_metas(list, nested(list)?)
    }

    pub(crate) fn from_metas(
        list: &MetaList,
        metas: impl IntoIterator<Item = Meta>,
    ) -> syn::Result<Self> {
        let mut name = None;
        let mut description = None;
        for meta in metas {
            let Meta::NameValue(nv) = meta else {
                return Err(syn::Error::new_spanned(
                    meta,
                    "expected `name = Type` or `description = \"...\"`",
                ));
            };
            if nv.path.is_ident("name") {
                name = Some(syn::parse2::<Ident>(nv.value.to_token_stream())?);
            } else if nv.path.is_ident("description") {
                description = Some(crate::lit_str(&nv.value)?);
            } else {
                return Err(syn::Error::new_spanned(
                    nv.path,
                    "expected `name` or `description`",
                ));
            }
        }
        let missing = |what: &str| syn::Error::new_spanned(list, format!("`{what}` is required"));
        Ok(Self {
            name: name.ok_or_else(|| missing("name"))?,
            description: description.ok_or_else(|| missing("description"))?,
        })
    }
}

struct FilterSpec {
    name: Ident,
    ty: Type,
    on: TokenStream2,
    with: Option<Path>,
    description: Option<LitStr>,
    column: Option<String>,
    presence: bool,
}

struct SortSpec {
    name: Ident,
    on: Vec<TokenStream2>,
    default: bool,
    ci: bool,
    column: Option<String>,
}

enum SearchSpec {
    On(TokenStream2),
    Column(Ident),
    With(Path),
}

#[derive(Default)]
struct Specs {
    filters: Vec<FilterSpec>,
    sorts: Vec<SortSpec>,
    searches: Vec<SearchSpec>,
    identified: bool,
}

fn pascal(ident: &Ident) -> Ident {
    let text: String = ident
        .to_string()
        .split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect();
    format_ident!("{text}")
}

pub(crate) fn option_inner(ty: &Type) -> Option<&Type> {
    if let Type::Path(path) = ty
        && let Some(last) = path.path.segments.last()
        && last.ident == "Option"
        && let PathArguments::AngleBracketed(args) = &last.arguments
        && let Some(GenericArgument::Type(inner)) = args.args.first()
    {
        return Some(inner);
    }
    None
}

fn unwrapped(ty: &Type) -> Type {
    option_inner(ty).unwrap_or(ty).clone()
}

struct FieldPath {
    suffix: TokenStream2,
    tail_field: Ident,
}

impl Parse for FieldPath {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut tail_field: Ident = input.parse()?;
        let mut suffix = quote! { .#tail_field };
        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            tail_field = input.parse()?;
            suffix.extend(quote! { .#tail_field });
        }
        Ok(Self { suffix, tail_field })
    }
}

struct FieldPaths(Vec<FieldPath>);

impl Parse for FieldPaths {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::token::Paren) {
            let inner;
            syn::parenthesized!(inner in input);
            let paths = Punctuated::<FieldPath, Token![,]>::parse_terminated(&inner)?;
            return Ok(Self(paths.into_iter().collect()));
        }
        Ok(Self(vec![input.parse()?]))
    }
}

fn field_path(expr: &Expr) -> syn::Result<FieldPath> {
    syn::parse2(expr.to_token_stream())
}

fn parse_type(expr: &Expr) -> syn::Result<Type> {
    syn::parse2(expr.to_token_stream())
}

fn parse_path(expr: &Expr) -> syn::Result<Path> {
    syn::parse2(expr.to_token_stream())
}

pub(crate) fn nested(list: &MetaList) -> syn::Result<Punctuated<Meta, Token![,]>> {
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
}

fn is_bool(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.is_ident("bool"))
}

fn filter_spec(field: &Ident, field_ty: &Type, list: Option<&MetaList>) -> syn::Result<FilterSpec> {
    let mut spec = FilterSpec {
        name: field.clone(),
        ty: unwrapped(field_ty),
        on: quote! { .#field },
        with: None,
        description: None,
        column: Some(field.to_string()),
        presence: false,
    };
    let mut typed = false;
    let mut rooted = false;
    let mut named = false;
    for meta in list.map(nested).transpose()?.unwrap_or_default() {
        let Meta::NameValue(nv) = &meta else {
            return Err(syn::Error::new_spanned(meta, "expected `key = value`"));
        };
        match nv.path.get_ident().map(ToString::to_string).as_deref() {
            Some("on") => {
                let path = field_path(&nv.value)?;
                let suffix = path.suffix;
                spec.on = quote! { .#field #suffix };
                if !named {
                    spec.name = path.tail_field;
                }
                rooted = true;
            }
            Some("name") => {
                spec.name = syn::parse2(nv.value.to_token_stream())?;
                named = true;
            }
            Some("ty") => {
                spec.ty = parse_type(&nv.value)?;
                typed = true;
            }
            Some("with") => spec.with = Some(parse_path(&nv.value)?),
            Some("description") => spec.description = Some(crate::lit_str(&nv.value)?),
            _ => {
                return Err(syn::Error::new_spanned(
                    &nv.path,
                    "expected `on`, `name`, `ty`, `with` or `description`",
                ));
            }
        }
    }
    if rooted && !typed {
        return Err(syn::Error::new_spanned(
            list,
            "a filter `on` a sub-field needs `ty`",
        ));
    }
    if rooted || spec.with.is_some() {
        spec.column = None;
    }
    spec.presence =
        is_bool(&spec.ty) && option_inner(field_ty).is_some_and(|inner| !is_bool(inner));
    Ok(spec)
}

fn sort_spec(field: &Ident, list: Option<&MetaList>) -> syn::Result<SortSpec> {
    let mut spec = SortSpec {
        name: pascal(field),
        on: vec![quote! { .#field }],
        default: false,
        ci: false,
        column: Some(field.to_string()),
    };
    let mut named = false;
    for meta in list.map(nested).transpose()?.unwrap_or_default() {
        match &meta {
            Meta::Path(p) if p.is_ident("default") => spec.default = true,
            Meta::Path(p) if p.is_ident("ci") => spec.ci = true,
            Meta::NameValue(nv) if nv.path.is_ident("name") => {
                spec.name = syn::parse2(nv.value.to_token_stream())?;
                named = true;
            }
            Meta::NameValue(nv) if nv.path.is_ident("on") => {
                let FieldPaths(paths) = syn::parse2(nv.value.to_token_stream())?;
                spec.on = Vec::new();
                spec.column = None;
                for (index, path) in paths.into_iter().enumerate() {
                    if index == 0 && !named {
                        spec.name = pascal(&path.tail_field);
                    }
                    let suffix = path.suffix;
                    spec.on.push(quote! { .#field #suffix });
                }
            }
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    meta,
                    "expected `on`, `name`, `default` or `ci`",
                ));
            }
        }
    }
    Ok(spec)
}

fn search_spec(field: &Ident, list: Option<&MetaList>) -> syn::Result<SearchSpec> {
    let Some(list) = list else {
        return Ok(SearchSpec::Column(field.clone()));
    };
    let metas = nested(list)?;
    if metas.len() == 1
        && let Some(Meta::NameValue(nv)) = metas.first()
    {
        if nv.path.is_ident("on") {
            let suffix = field_path(&nv.value)?.suffix;
            return Ok(SearchSpec::On(quote! { .#field #suffix }));
        }
        if nv.path.is_ident("with") {
            return Ok(SearchSpec::With(parse_path(&nv.value)?));
        }
    }
    Err(syn::Error::new_spanned(
        list,
        "expected `on = path` or `with = path`",
    ))
}

fn take_field(
    attrs: &mut Vec<Attribute>,
    field: &Ident,
    ty: &Type,
    specs: &mut Specs,
) -> syn::Result<()> {
    split_orca_metas(attrs, |meta| {
        let listing = ["filter", "sort", "search"]
            .iter()
            .any(|key| meta.path().is_ident(key));
        let list = match &meta {
            Meta::List(list) => Some(list),
            Meta::NameValue(nv) if listing => {
                return Err(syn::Error::new_spanned(
                    nv,
                    "write `filter`, `sort` and `search` bare or as `key(...)`, never `key = value`",
                ));
            }
            Meta::Path(_) | Meta::NameValue(_) => None,
        };
        if meta.path().is_ident("filter") {
            specs.filters.push(filter_spec(field, ty, list)?);
        } else if meta.path().is_ident("sort") {
            specs.sorts.push(sort_spec(field, list)?);
        } else if meta.path().is_ident("search") {
            specs.searches.push(search_spec(field, list)?);
        } else {
            return Ok(Some(meta));
        }
        Ok(None)
    })
}

fn take(item: &mut DeriveInput) -> syn::Result<Specs> {
    let mut specs = Specs::default();
    for field in named_fields_mut(item) {
        if let Some(ident) = field.ident.clone() {
            specs.identified |= ident == "id";
            let ty = field.ty.clone();
            take_field(&mut field.attrs, &ident, &ty, &mut specs)?;
        }
    }
    Ok(specs)
}

pub(crate) fn derived(
    attr: &PluginStructAttr,
    flags: &[OrcaStructFlag],
    description: &LitStr,
    item: DeriveInput,
) -> TokenStream2 {
    let generated = PluginStructAttr {
        flags: flags.iter().copied().collect(),
        description: Some(description.clone()),
        rename_all: None,
        crate_path: attr.crate_path.clone(),
        filter: None,
        sort: None,
        patch: None,
        draft: None,
        settings: None,
        view: None,
    };
    expand(&generated, item)
}

fn filter_struct(
    attr: &PluginStructAttr,
    kind: &ListType,
    vis: &Visibility,
    specs: &Specs,
) -> TokenStream2 {
    let name = &kind.name;
    let fields = specs.filters.iter().map(|f| {
        let (field, ty) = (&f.name, &f.ty);
        let description = f.description.iter();
        quote! {
            #[arg(long)]
            #[orca(optional #( , description = #description )*)]
            #vis #field: Option<#ty>
        }
    });
    let declared: DeriveInput = parse_quote! {
        #vis struct #name { #( #fields ),* }
    };
    derived(
        attr,
        &[OrcaStructFlag::Args, OrcaStructFlag::Default],
        &kind.description,
        declared,
    )
}

fn filter_checks(specs: &Specs, krate: &TokenStream2) -> Vec<TokenStream2> {
    specs
        .filters
        .iter()
        .map(|f| {
            let field = &f.name;
            let on = &f.on;
            f.with.as_ref().map_or_else(
                || {
                    quote! {
                        self.#field.as_ref().is_none_or(|wanted| {
                            #krate::resource::FilterField::filter_eq(&item #on, wanted)
                        })
                    }
                },
                |with| quote! { self.#field.as_ref().is_none_or(|wanted| #with(item, wanted)) },
            )
        })
        .collect()
}

fn searched_fn(owner: &Ident, specs: &Specs, krate: &TokenStream2) -> Option<TokenStream2> {
    let texts: Vec<TokenStream2> = specs
        .searches
        .iter()
        .map(|s| match s {
            SearchSpec::On(on) => {
                quote! { #krate::resource::SearchText::search_text(&item #on) }
            }
            SearchSpec::Column(field) => {
                quote! { #krate::resource::SearchText::search_text(&item.#field) }
            }
            SearchSpec::With(with) => quote! { #with(item) },
        })
        .collect();
    (!texts.is_empty()).then(|| {
        quote! {
            fn searched(item: &#owner) -> ::std::vec::Vec<&str> {
                ::std::vec![ #( #texts ),* ]
            }
        }
    })
}

fn columns_fn(specs: &Specs, krate: &TokenStream2) -> Option<TokenStream2> {
    let pushed = specs
        .filters
        .iter()
        .map(|f| {
            let field = &f.name;
            let column = f.column.as_ref()?;
            let matched = if f.presence {
                quote! { ::core::option::Option::Some(#krate::resource::ColumnMatch::Present(*wanted)) }
            } else {
                quote! { #krate::resource::ColumnMatch::equals(wanted) }
            };
            Some(quote! {
                if let ::core::option::Option::Some(wanted) = &self.#field {
                    columns.push((#column, #matched?));
                }
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(quote! {
        fn columns(
            &self,
        ) -> ::core::option::Option<::std::vec::Vec<(&'static str, #krate::resource::ColumnMatch)>> {
            let mut columns = ::std::vec::Vec::new();
            #( #pushed )*
            ::core::option::Option::Some(columns)
        }
    })
}

fn search_columns(specs: &Specs) -> Option<TokenStream2> {
    let columns = specs
        .searches
        .iter()
        .map(|s| match s {
            SearchSpec::Column(field) => Some(field.to_string()),
            SearchSpec::On(_) | SearchSpec::With(_) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(quote! {
        const SEARCH_COLUMNS: ::core::option::Option<&'static [&'static str]> =
            ::core::option::Option::Some(&[ #( #columns ),* ]);
    })
}

fn filter_items(
    attr: &PluginStructAttr,
    owner: &Ident,
    vis: &Visibility,
    specs: &Specs,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let Some(kind) = &attr.filter else {
        if let Some(first) = specs.filters.first() {
            return Err(syn::Error::new_spanned(
                &first.name,
                "a field filter needs `filter(name = ..., description = ...)` on the item",
            ));
        }
        if !specs.searches.is_empty() {
            return Err(syn::Error::new_spanned(
                owner,
                "`search` needs an item `filter(...)`",
            ));
        }
        return Ok(TokenStream2::new());
    };
    let name = &kind.name;
    if specs.filters.is_empty() {
        return Err(syn::Error::new_spanned(
            name,
            "a filter needs at least one `filter` field",
        ));
    }
    let declared = filter_struct(attr, kind, vis, specs);
    let unset = specs.filters.iter().map(|f| {
        let field = &f.name;
        quote! { self.#field.is_none() }
    });
    let checks = filter_checks(specs, krate);
    let searched = searched_fn(owner, specs, krate);
    let columns = columns_fn(specs, krate);
    let search_columns = search_columns(specs);
    Ok(quote! {
        #declared

        impl #krate::api::IsEmpty for #name {
            fn is_empty(&self) -> bool {
                #( #unset )&&*
            }
        }

        impl #krate::resource::Filterable<#owner> for #name {
            #search_columns

            fn matches(&self, item: &#owner) -> bool {
                #( #checks )&&*
            }

            #searched

            #columns
        }
    })
}

fn sort_column_fn(specs: &Specs, krate: &TokenStream2) -> Option<TokenStream2> {
    specs
        .sorts
        .iter()
        .map(|s| {
            let column = s.column.as_ref()?;
            let variant = &s.name;
            let folded = s.ci;
            Some(quote! {
                Self::#variant => #krate::resource::SortColumn { name: #column, folded: #folded }
            })
        })
        .collect::<Option<Vec<_>>>()
        .map(|arms| {
            quote! {
                fn column(self) -> ::core::option::Option<#krate::resource::SortColumn> {
                    ::core::option::Option::Some(match self {
                        #( #arms, )*
                    })
                }
            }
        })
}

fn keyset_fns(owner: &Ident, specs: &Specs, krate: &TokenStream2) -> TokenStream2 {
    let valued = specs.sorts.iter().map(|s| {
        let variant = &s.name;
        let on = &s.on;
        quote! {
            Self::#variant => ::std::vec![ #( #krate::paging::sort_value(&item #on)? ),* ]
        }
    });
    let measured = specs.sorts.iter().map(|s| {
        let variant = &s.name;
        let mut keys = s.on.iter().enumerate().map(|(at, on)| {
            if s.ci {
                quote! {{
                    let wanted: ::std::string::String = #krate::paging::sort_field(values, #at)?;
                    item #on.chars().flat_map(char::to_lowercase)
                        .cmp(wanted.chars().flat_map(char::to_lowercase))
                }}
            } else {
                quote! { item #on.cmp(&#krate::paging::sort_field(values, #at)?) }
            }
        });
        let first = keys.next().unwrap_or_default();
        quote! { Self::#variant => #first #( .then(#keys) )* }
    });
    quote! {
            fn sort_values(
                self,
                item: &#owner,
            ) -> ::anyhow::Result<::std::vec::Vec<#krate::paging::SortValue>> {
                ::core::result::Result::Ok(match self {
                    #( #valued, )*
                })
            }

            fn compare_values(
                self,
                item: &#owner,
                values: &[#krate::paging::SortValue],
            ) -> ::core::option::Option<::core::cmp::Ordering> {
                ::core::option::Option::Some(match self {
                    #( #measured, )*
                })
            }

            fn id_value(item: &#owner) -> ::anyhow::Result<#krate::paging::SortValue> {
                #krate::paging::sort_value(&item.id)
            }

            fn compare_id(
                item: &#owner,
                id: &#krate::paging::SortValue,
            ) -> ::core::option::Option<::core::cmp::Ordering> {
                ::core::option::Option::Some(
                    item.id.cmp(&#krate::paging::sort_field(::core::slice::from_ref(id), 0)?),
                )
            }
    }
}

fn sort_items(
    attr: &PluginStructAttr,
    owner: &Ident,
    vis: &Visibility,
    specs: &Specs,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let Some(kind) = &attr.sort else {
        return specs.sorts.first().map_or_else(
            || Ok(TokenStream2::new()),
            |first| {
                Err(syn::Error::new_spanned(
                    &first.name,
                    "a field sort needs `sort(name = ..., description = ...)` on the item",
                ))
            },
        );
    };
    let name = &kind.name;
    if !specs.identified {
        return Err(syn::Error::new_spanned(
            owner,
            "`sort` breaks ties by id, so the item needs an `id` field",
        ));
    }
    if specs.sorts.is_empty() {
        return Err(syn::Error::new_spanned(
            name,
            "a sort needs at least one `sort` field",
        ));
    }
    let variants = specs.sorts.iter().map(|s| &s.name);
    let declared: DeriveInput = parse_quote! {
        #vis enum #name { #( #variants ),* }
    };
    let declared = derived(
        attr,
        &[
            OrcaStructFlag::Args,
            OrcaStructFlag::Copy,
            OrcaStructFlag::Eq,
        ],
        &kind.description,
        declared,
    );
    let defaulted = specs.sorts.iter().find(|s| s.default).map(|s| {
        let variant = &s.name;
        quote! { const DEFAULT: ::core::option::Option<Self> = ::core::option::Option::Some(Self::#variant); }
    });
    let arms = specs.sorts.iter().map(|s| {
        let variant = &s.name;
        let mut keys = s.on.iter().map(|on| {
            if s.ci {
                quote! {
                    a #on.chars().flat_map(char::to_lowercase)
                        .cmp(b #on.chars().flat_map(char::to_lowercase))
                }
            } else {
                quote! { a #on.cmp(&b #on) }
            }
        });
        let first = keys.next().unwrap_or_default();
        quote! { Self::#variant => #first #( .then_with(|| #keys) )* }
    });
    let keyset = keyset_fns(owner, specs, krate);
    let column = sort_column_fn(specs, krate);
    Ok(quote! {
        #declared

        impl #krate::resource::Sortable<#owner> for #name {
            #defaulted

            #column

            fn compare(self, a: &#owner, b: &#owner) -> ::core::cmp::Ordering {
                match self {
                    #( #arms, )*
                }
                .then_with(|| <Self as #krate::resource::Sortable<#owner>>::by_id(a, b))
            }

            fn by_id(a: &#owner, b: &#owner) -> ::core::cmp::Ordering {
                a.id.cmp(&b.id)
            }

            fn id_of(item: &#owner) -> ::std::string::String {
                #krate::resource::SearchText::search_text(&item.id).to_owned()
            }

            #keyset
        }
    })
}

pub fn generate(attr: &PluginStructAttr, item: &mut DeriveInput) -> syn::Result<TokenStream2> {
    let specs = take(item)?;
    let krate = dependency_path(attr, "contract").path;
    let filter = filter_items(attr, &item.ident, &item.vis, &specs, &krate)?;
    let sort = sort_items(attr, &item.ident, &item.vis, &specs, &krate)?;
    Ok(quote! { #filter #sort })
}
