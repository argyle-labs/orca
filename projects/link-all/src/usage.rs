use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItem, Item, Macro, Meta, TraitItem, UseTree};

use crate::cfg::{Cfg, path_name};
use crate::cond::Cond;

const MACROS: &[&str] = &["object", "tool", "route", "seam"];
const SUBMIT: &str = "submit";

#[derive(Default)]
pub(crate) struct ImportScope<'c> {
    crates: &'c [String],
    bare: BTreeMap<String, String>,
    glob: bool,
    submit: BTreeSet<String>,
}

impl<'c> ImportScope<'c> {
    pub(crate) fn of(items: &[Item], crates: &'c [String]) -> Self {
        let mut scope = Self {
            crates,
            ..Self::default()
        };
        for item in items {
            if let Item::Use(item) = item {
                scope.walk(&item.tree, &mut Vec::new());
            }
        }
        scope
    }

    fn is_orca(&self, segment: Option<&String>) -> bool {
        segment.is_some_and(|segment| self.crates.contains(segment))
    }

    fn walk(&mut self, tree: &UseTree, prefix: &mut Vec<String>) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.walk(&path.tree, prefix);
                prefix.pop();
            }
            UseTree::Name(name) => {
                self.leaf(prefix, name.ident.to_string(), name.ident.to_string());
            }
            UseTree::Rename(rename) => {
                self.leaf(prefix, rename.ident.to_string(), rename.rename.to_string());
            }
            UseTree::Glob(_) => {
                self.glob |= self.is_orca(prefix.first());
                if prefix.as_slice() == ["inventory"] {
                    self.submit.insert(SUBMIT.to_owned());
                }
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.walk(tree, prefix);
                }
            }
        }
    }

    fn leaf(&mut self, prefix: &[String], name: String, local: String) {
        if prefix == ["inventory"] && name == SUBMIT {
            self.submit.insert(local);
        } else if self.is_orca(prefix.first()) && MACROS.contains(&name.as_str()) {
            self.bare.insert(local, name);
        }
    }

    pub(crate) fn macro_name(&self, path: &syn::Path) -> Option<String> {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let name = match segments.as_slice() {
            [krate, name] if self.crates.contains(krate) => Some(name.clone()),
            [single] => self
                .bare
                .get(single)
                .cloned()
                .or_else(|| self.glob.then(|| single.clone())),
            _ => None,
        };
        name.filter(|name| MACROS.contains(&name.as_str()))
    }

    pub(crate) fn marks(&self, meta: &Meta) -> bool {
        self.macro_name(meta.path())
            .is_some_and(|name| name != "seam" || matches!(meta, Meta::List(_)))
    }

    fn mentions(&self, mac: &Macro) -> bool {
        path_name(&mac.path) == "inventory::submit"
            || mac
                .path
                .get_ident()
                .is_some_and(|ident| self.submit.contains(&ident.to_string()))
            || self.is_orca(
                mac.path
                    .segments
                    .first()
                    .map(|s| s.ident.to_string())
                    .as_ref(),
            )
            || self.tokens_mention(mac.tokens.clone())
    }

    fn tokens_mention(&self, tokens: TokenStream) -> bool {
        tokens.into_iter().any(|token| match token {
            TokenTree::Ident(ident) => {
                let ident = ident.to_string();
                self.crates.contains(&ident)
                    || (ident == SUBMIT && self.crates.iter().any(|c| c == "inventory"))
            }
            TokenTree::Group(group) => self.tokens_mention(group.stream()),
            TokenTree::Punct(_) | TokenTree::Literal(_) => false,
        })
    }
}

pub(crate) struct MacroUsage<'v> {
    scope: &'v ImportScope<'v>,
    cfg: &'v Cfg<'v>,
    at: &'v Path,
    when: Cond,
    pub(crate) uses: Cond,
    pub(crate) error: Option<String>,
}

impl<'v> MacroUsage<'v> {
    pub(crate) fn new(
        scope: &'v ImportScope<'v>,
        cfg: &'v Cfg<'v>,
        at: &'v Path,
        when: Cond,
    ) -> Self {
        Self {
            scope,
            cfg,
            at,
            when,
            uses: Cond::never(),
            error: None,
        }
    }

    fn admit(&mut self, attrs: &[Attribute]) -> Option<Cond> {
        let admitted = self.cfg.effective(attrs, self.at).and_then(|metas| {
            let admitted = self.when.and(&self.cfg.admits(&metas, self.at)?);
            for (_, when) in metas.iter().filter(|(meta, _)| self.scope.marks(meta)) {
                self.uses = self.uses.or(&admitted.and(when));
            }
            Ok(admitted)
        });
        match admitted {
            Ok(admitted) if !admitted.is_never() => Some(admitted),
            Ok(_) => None,
            Err(e) => {
                self.error.get_or_insert(e);
                None
            }
        }
    }

    fn within(&mut self, attrs: &[Attribute], visit: impl FnOnce(&mut Self)) {
        if let Some(admitted) = self.admit(attrs) {
            let outer = std::mem::replace(&mut self.when, admitted);
            visit(self);
            self.when = outer;
        }
    }
}

macro_rules! attrs_of {
    ($item:expr, $kind:ident, $($variant:ident),*) => {
        $(if let $kind::$variant(inner) = $item {
            return &inner.attrs;
        })*
    };
}

pub(crate) fn attrs(item: &Item) -> &[Attribute] {
    attrs_of!(
        item,
        Item,
        Const,
        Enum,
        ExternCrate,
        Fn,
        ForeignMod,
        Impl,
        Macro,
        Mod,
        Static,
        Struct,
        Trait,
        TraitAlias,
        Type,
        Union,
        Use
    );
    &[]
}

fn impl_attrs(item: &ImplItem) -> &[Attribute] {
    attrs_of!(item, ImplItem, Const, Fn, Type, Macro);
    &[]
}

fn trait_attrs(item: &TraitItem) -> &[Attribute] {
    attrs_of!(item, TraitItem, Const, Fn, Type, Macro);
    &[]
}

impl<'ast> Visit<'ast> for MacroUsage<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        self.within(attrs(item), |usage| visit::visit_item(usage, item));
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        self.within(impl_attrs(item), |usage| {
            visit::visit_impl_item(usage, item);
        });
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        self.within(trait_attrs(item), |usage| {
            visit::visit_trait_item(usage, item);
        });
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if self.scope.mentions(mac) {
            self.uses = self.uses.or(&self.when);
        }
    }
}
