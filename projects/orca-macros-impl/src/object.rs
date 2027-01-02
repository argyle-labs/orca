use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{ToTokens, format_ident, quote};
use syn::punctuated::Punctuated;
use syn::{DeriveInput, Expr, Ident, LitStr, Meta, MetaList, Token, parse_quote};

use crate::snake_aliases::Case;

const COMPANIONS: [(&str, &str); 5] = [
    ("filter", "Filter"),
    ("sort", "Sort"),
    ("patch", "Changes"),
    ("draft", "Draft"),
    ("settings", "Settings"),
];

struct Sub {
    name: Ident,
    child: syn::Path,
    shape: SubShape,
}

#[derive(Clone, Copy)]
enum SubShape {
    Post,
    List,
    Get,
}

#[derive(Default)]
struct Guards {
    step_up: Vec<Ident>,
    second_factor: Vec<Ident>,
    on_system: Vec<Ident>,
    local_only: Vec<Ident>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum RunsFor {
    #[default]
    Here,
    OnSystem,
    SystemScoped,
}

#[derive(Default)]
enum ObjectKind {
    #[default]
    Shape,
    Error,
    Plain,
    Table(MetaList),
    Row(LitStr),
}

#[derive(Default)]
struct ObjectAttr {
    shape: Vec<Meta>,
    body: ObjectKind,
    aliases: Option<Case>,
    replicate: Option<MetaList>,
    resource: Option<LitStr>,
    kind: Option<Ident>,
    verbs: Vec<Ident>,
    step_up: Vec<Ident>,
    second_factor: Vec<Ident>,
    on_system: Vec<Ident>,
    reach: RunsFor,
    federated: bool,
    subs: Vec<Sub>,
    guards: Guards,
    parent: Option<Parent>,
    parent_guards: ParentGuards,
    table_extras: Vec<MetaList>,
    table_key: Option<Expr>,
    delete_options: Option<Expr>,
    store: Option<Expr>,
    rules: Vec<MetaList>,
}

struct Parent {
    path: LitStr,
    listed: bool,
}

#[derive(Default, Clone, Copy)]
struct ParentGuards {
    step_up: bool,
    second_factor: bool,
}

impl ObjectAttr {
    fn parse(metas: Punctuated<Meta, Token![,]>, ty: &Ident) -> syn::Result<Self> {
        let mut out = Self::default();
        for meta in metas {
            match &meta {
                Meta::Path(p) if p.is_ident("error") => out.body = ObjectKind::Error,
                Meta::Path(p) if p.is_ident("plain") => out.body = ObjectKind::Plain,
                Meta::Path(p) if p.is_ident("singleton") => out.kind = p.get_ident().cloned(),
                Meta::Path(p) if p.is_ident("step_up") => out.parent_guards.step_up = true,
                Meta::Path(p) if p.is_ident("second_factor") => {
                    out.parent_guards.second_factor = true;
                }
                Meta::Path(p) if p.is_ident("on_system") => out.reach = RunsFor::OnSystem,
                Meta::Path(p) if p.is_ident("system_scoped") => out.reach = RunsFor::SystemScoped,
                Meta::NameValue(nv) if nv.path.is_ident("aliases") => {
                    out.aliases = Some(parse_case(&nv.value)?);
                }
                Meta::NameValue(nv)
                    if nv.path.is_ident("sub_of") || nv.path.is_ident("sublist_of") =>
                {
                    out.parent = Some(Parent {
                        path: crate::lit_str(&nv.value)?,
                        listed: nv.path.is_ident("sublist_of"),
                    });
                }
                Meta::NameValue(nv) if nv.path.is_ident("delete_options") => {
                    out.delete_options = Some(nv.value.clone());
                }
                Meta::NameValue(nv) if nv.path.is_ident("resource") => {
                    out.resource = Some(crate::lit_str(&nv.value)?);
                }
                Meta::List(l) if l.path.is_ident("replicate") => out.replicate = Some(l.clone()),
                Meta::NameValue(nv) if nv.path.is_ident("key") => {
                    out.table_key = Some(nv.value.clone());
                }
                Meta::NameValue(nv) if nv.path.is_ident("store") => {
                    out.store = Some(nv.value.clone());
                }
                Meta::NameValue(nv) if nv.path.is_ident("table") => {
                    out.body = ObjectKind::Row(crate::lit_str(&nv.value)?);
                }
                Meta::List(l)
                    if l.path.is_ident("index")
                        || l.path.is_ident("trigger")
                        || l.path.is_ident("conflict") =>
                {
                    out.table_extras.push(l.clone());
                }
                Meta::List(l) if l.path.is_ident("table") => {
                    out.body = ObjectKind::Table(l.clone());
                }
                Meta::List(l) if l.path.is_ident("verbs") => out.parse_verbs(l)?,
                Meta::List(l) if l.path.is_ident("rules") => out.rules.push(l.clone()),
                Meta::Path(p) if p.is_ident("federated") => out.federated = true,
                Meta::List(l)
                    if l.path.is_ident("sub")
                        || l.path.is_ident("sublist")
                        || l.path.is_ident("subget") =>
                {
                    out.subs.extend(parse_subs(l)?);
                }
                Meta::List(l) if out.guards.of(&l.path).is_some() => {
                    if let Some(guarded) = out.guards.of(&l.path) {
                        guarded.extend(parse_names(l)?);
                    }
                }
                Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                    out.shape.push(default_companion_name(meta, ty)?);
                }
            }
        }
        out.stored_row(ty)?;
        if let Some(first) = out.table_extras.first()
            && !matches!(out.body, ObjectKind::Row(_))
        {
            return Err(syn::Error::new_spanned(
                first,
                "`index`, `trigger` and `conflict` belong to a `table = \"...\"` row",
            ));
        }
        Ok(out)
    }
}

impl ObjectAttr {
    fn stored_row(&mut self, ty: &Ident) -> syn::Result<()> {
        if self.store.is_some() && matches!(self.body, ObjectKind::Shape) && self.shape.is_empty() {
            self.body = ObjectKind::Row(LitStr::new(
                &crate::table_schema::snake_table(ty),
                Span::call_site(),
            ));
        }
        if let Some(store) = &self.store
            && !matches!(self.body, ObjectKind::Row(_))
        {
            return Err(syn::Error::new_spanned(
                store,
                "`store = ...` declares a stored row; drop other shape keys or add `table = \"...\"`",
            ));
        }
        Ok(())
    }
}

impl Guards {
    fn of(&mut self, path: &syn::Path) -> Option<&mut Vec<Ident>> {
        match path.get_ident()?.to_string().as_str() {
            "step_up" => Some(&mut self.step_up),
            "second_factor" => Some(&mut self.second_factor),
            "on_system" => Some(&mut self.on_system),
            "local_only" => Some(&mut self.local_only),
            _ => None,
        }
    }
}

fn parse_names(list: &MetaList) -> syn::Result<Vec<Ident>> {
    Ok(list
        .parse_args_with(Punctuated::<Ident, Token![,]>::parse_terminated)?
        .into_iter()
        .collect())
}

impl ObjectAttr {
    fn parse_verbs(&mut self, list: &MetaList) -> syn::Result<()> {
        for verb in list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            let name = verb
                .path()
                .get_ident()
                .cloned()
                .ok_or_else(|| syn::Error::new_spanned(verb.path(), "expected a verb"))?;
            if let Meta::List(options) = &verb {
                for option in
                    options.parse_args_with(Punctuated::<Ident, Token![,]>::parse_terminated)?
                {
                    self.guard_verb(&name, &option)?;
                }
            }
            self.verbs.push(name);
        }
        Ok(())
    }

    fn guard_verb(&mut self, verb: &Ident, option: &Ident) -> syn::Result<()> {
        match option.to_string().as_str() {
            "step_up" => self.step_up.push(verb.clone()),
            "second_factor" => self.second_factor.push(verb.clone()),
            "on_system" => self.on_system.push(verb.clone()),
            _ => {
                return Err(syn::Error::new_spanned(
                    option,
                    "expected `step_up`, `second_factor` or `on_system`",
                ));
            }
        }
        Ok(())
    }

    fn registered_verbs(&self) -> Vec<Ident> {
        self.verbs
            .iter()
            .map(|verb| {
                let homed = ["list", "create", "patch", "delete"]
                    .iter()
                    .any(|v| verb == v);
                if self.federated && homed {
                    format_ident!("federated_{verb}")
                } else {
                    verb.clone()
                }
            })
            .collect()
    }
}

fn parse_subs(list: &MetaList) -> syn::Result<Vec<Sub>> {
    let shape = if list.path.is_ident("sublist") {
        SubShape::List
    } else if list.path.is_ident("subget") {
        SubShape::Get
    } else {
        SubShape::Post
    };
    list.parse_args_with(Punctuated::<syn::MetaNameValue, Token![,]>::parse_terminated)?
        .into_iter()
        .map(|nv| {
            let name = nv
                .path
                .get_ident()
                .cloned()
                .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected a name"))?;
            Ok(Sub {
                name,
                child: crate::parse_path(&nv.value)?,
                shape,
            })
        })
        .collect()
}

fn parse_case(value: &Expr) -> syn::Result<Case> {
    match value.to_token_stream().to_string().as_str() {
        "snake" => Ok(Case::Snake),
        "camel" => Ok(Case::Camel),
        _ => Err(syn::Error::new_spanned(
            value,
            "expected `aliases = snake` or `aliases = camel`",
        )),
    }
}

fn default_companion_name(meta: Meta, ty: &Ident) -> syn::Result<Meta> {
    let Meta::List(list) = &meta else {
        return Ok(meta);
    };
    let Some((_, suffix)) = COMPANIONS.iter().find(|(key, _)| list.path.is_ident(key)) else {
        return Ok(meta);
    };
    let nested = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
    if nested.iter().any(|m| m.path().is_ident("name")) {
        return Ok(meta);
    }
    let name = format_ident!("{ty}{suffix}");
    let path = &list.path;
    let nested = nested.iter();
    Ok(parse_quote!(#path(name = #name #(, #nested)*)))
}

pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    expand_inner(attr, item).unwrap_or_else(syn::Error::into_compile_error)
}

fn expand_inner(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let mut input: DeriveInput = syn::parse2(item)?;
    let metas = syn::parse::Parser::parse2(Punctuated::<Meta, Token![,]>::parse_terminated, attr)?;
    let attr = ObjectAttr::parse(metas, &input.ident)?;
    if let Some(case) = attr.aliases {
        input = syn::parse2(crate::snake_aliases::expand(input, case))?;
    }
    if attr.store.is_some() {
        crate::inference::infer(&mut input, attr.table_key.is_some())?;
    }
    let validated = !matches!(attr.body, ObjectKind::Error)
        && (attr.store.is_some() || !attr.rules.is_empty() || declares_rules(&input));
    let declared = crate::rules::take(&mut input, &attr.rules)?;
    let validate = validated.then(|| crate::rules::validate_impl(&input, &declared));
    let replicated = attr
        .replicate
        .as_ref()
        .map(|list| crate::replicated::expand_replicated_list(&input, list));
    let body = match &attr.body {
        ObjectKind::Error => crate::orca_error::expand(input.clone()),
        ObjectKind::Table(table) => {
            let table: crate::endpoint_resource_attr::EndpointResourceAttr =
                syn::parse2(table.tokens.clone())?;
            let item: syn::ItemStruct = syn::parse2(input.to_token_stream())?;
            crate::endpoint_resource_attr::expand(table, &item)?
        }
        ObjectKind::Row(table) => {
            let shape = &attr.shape;
            let shape = (!shape.is_empty())
                .then(|| syn::parse2::<crate::plugin_struct::PluginStructAttr>(quote!(#(#shape),*)))
                .transpose()?;
            crate::table_schema::expand(
                &crate::table_schema::RowDecl {
                    table,
                    extras: &attr.table_extras,
                    table_key: attr.table_key.as_ref(),
                    store: attr.store.as_ref(),
                },
                shape.as_ref(),
                input.clone(),
            )?
        }
        ObjectKind::Plain => input.to_token_stream(),
        ObjectKind::Shape => {
            let shape = &attr.shape;
            let shape: crate::plugin_struct::PluginStructAttr = syn::parse2(quote!(#(#shape),*))?;
            crate::plugin_struct::expand(&shape, input.clone())
        }
    };
    let registry = attr
        .resource
        .as_ref()
        .map(|name| registrations(&attr, &input.ident, name));
    let parent = attr
        .parent
        .as_ref()
        .map(|parent| parent_registration(parent, attr.parent_guards, attr.reach, &input.ident))
        .transpose()?;
    Ok(quote! {
        #body
        #validate
        #replicated
        #registry
        #parent
    })
}

fn registrations(attr: &ObjectAttr, ty: &Ident, name: &LitStr) -> TokenStream2 {
    let registry = crate::crate_path("tool_registry");
    let kind = attr
        .kind
        .clone()
        .unwrap_or_else(|| format_ident!("collection"));
    let registered = attr.registered_verbs();
    let (watch, verbs): (Vec<&Ident>, Vec<&Ident>) = registered.iter().partition(|v| *v == "watch");
    let step_up = &attr.step_up;
    let second_factor = &attr.second_factor;
    let on_system = &attr.on_system;
    let system_scoped = attr.reach == RunsFor::SystemScoped;
    let delete_options = attr.delete_options.as_ref().map_or_else(
        || quote!(#registry::contract::api::Singleton),
        ToTokens::to_token_stream,
    );
    let declared = (!verbs.is_empty()).then(|| {
        quote!(#registry::__orca_resource!(#kind #ty = #name, [#(#verbs),*], step_up [#(#step_up),*], second_factor [#(#second_factor),*], delete_options [#delete_options], system_scoped = #system_scoped, on_system [#(#on_system),*]);)
    });
    let listed = verbs.iter().any(|v| *v == "list" || *v == "federated_list");
    let inferred_watch = (listed && watch.is_empty())
        .then(|| quote!(impl #registry::contract::resource::Watchable for #ty {}));
    let watchable = listed || !watch.is_empty();
    let watched = watchable.then(|| quote!(#registry::__orca_watch!(#ty = #name);));
    let subs = attr.subs.iter().map(
        |Sub {
             name: sub,
             child: path,
             shape,
         }| {
            let step_up = attr.guards.step_up.contains(sub);
            let second_factor = attr.guards.second_factor.contains(sub);
            let on_system = attr.guards.on_system.contains(sub);
            let local_only = attr.guards.local_only.contains(sub);
            let sub = LitStr::new(&sub.to_string(), Span::call_site());
            match shape {
                SubShape::List => quote!(#registry::__orca_sublist!(#path = #name / #sub, on_system = #on_system, local_only = #local_only);),
                SubShape::Get => quote!(#registry::__orca_subget!(#path = #name / #sub, on_system = #on_system, local_only = #local_only);),
                SubShape::Post => {
                    quote!(#registry::__orca_subresource!(#path = #name / #sub, step_up = #step_up, second_factor = #second_factor, on_system = #on_system, local_only = #local_only);)
                }
            }
        },
    );
    let federated = attr.federated.then(|| {
        let watch = if watchable {
            quote!(Some(#registry::federation::watch::<#ty>))
        } else {
            quote!(None)
        };
        quote! {
            #registry::inventory::submit! {
                #registry::federation::registration::<#ty>(#watch)
            }
        }
    });
    quote! {
        #declared
        #inferred_watch
        #watched
        #federated
        #(#subs)*
    }
}

fn parent_registration(
    parent: &Parent,
    guards: ParentGuards,
    reach: RunsFor,
    ty: &Ident,
) -> syn::Result<TokenStream2> {
    let value = parent.path.value();
    let (of, sub) = value.split_once('/').ok_or_else(|| {
        syn::Error::new_spanned(
            &parent.path,
            "expected \"parent/sub\", such as \"workloads/logs\"",
        )
    })?;
    let registry = crate::crate_path("tool_registry");
    let ParentGuards {
        step_up,
        second_factor,
    } = guards;
    let on_system = reach == RunsFor::OnSystem;
    Ok(if parent.listed {
        quote!(#registry::__orca_sublist!(#ty = #of / #sub, on_system = #on_system, local_only = false);)
    } else {
        quote!(#registry::__orca_subresource!(#ty = #of / #sub, step_up = #step_up, second_factor = #second_factor, on_system = #on_system, local_only = false);)
    })
}

fn declares_rules(input: &DeriveInput) -> bool {
    let syn::Data::Struct(data) = &input.data else {
        return false;
    };
    data.fields.iter().flat_map(|f| &f.attrs).any(|a| {
        crate::plugin_struct::is_orca_field_attr(a)
            && a.meta
                .require_list()
                .ok()
                .and_then(|l| crate::listing::nested(l).ok())
                .is_some_and(|m| m.iter().any(|m| m.path().is_ident("rules")))
    })
}
