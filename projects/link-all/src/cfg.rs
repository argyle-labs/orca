use std::collections::BTreeMap;
use std::path::Path;

use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{Attribute, Expr, Lit, Meta};

use crate::LinkResult;
use crate::cond::{Atom, Cond};

pub(crate) struct Cfg<'a> {
    features: &'a BTreeMap<String, Cond>,
}

pub(crate) fn target(key: &str, at: &Path) -> LinkResult<Cond> {
    let unreadable = |e: syn::Error| {
        format!(
            "link-all: unreadable target `{key}` in {}: {e}",
            at.display()
        )
    };
    if !key.starts_with("cfg(") {
        return Err(format!(
            "link-all: target `{key}` in {} names a triple; use a `cfg(...)` key",
            at.display()
        ));
    }
    let meta: Meta = syn::parse_str(key).map_err(unreadable)?;
    let predicate: Meta = meta
        .require_list()
        .map_err(unreadable)?
        .parse_args()
        .map_err(unreadable)?;
    Cfg::new(&BTreeMap::new()).holds(&predicate, at)
}

impl<'a> Cfg<'a> {
    pub(crate) const fn new(features: &'a BTreeMap<String, Cond>) -> Self {
        Self { features }
    }

    pub(crate) fn feature(&self, feature: &str) -> Cond {
        self.features.get(feature).cloned().unwrap_or_default()
    }

    pub(crate) fn effective(
        &self,
        attrs: &[Attribute],
        at: &Path,
    ) -> LinkResult<Vec<(Meta, Cond)>> {
        let mut metas = Vec::new();
        for attr in attrs {
            self.unfold(attr.meta.clone(), &Cond::always(), at, &mut metas)?;
        }
        Ok(metas)
    }

    fn unfold(
        &self,
        meta: Meta,
        when: &Cond,
        at: &Path,
        metas: &mut Vec<(Meta, Cond)>,
    ) -> LinkResult<()> {
        let Meta::List(list) = &meta else {
            metas.push((meta, when.clone()));
            return Ok(());
        };
        if !list.path.is_ident("cfg_attr") {
            metas.push((meta, when.clone()));
            return Ok(());
        }
        let mut parts = list
            .parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)
            .map_err(|e| format!("link-all: unreadable #[cfg_attr] in {}: {e}", at.display()))?
            .into_iter();
        let condition = parts
            .next()
            .ok_or_else(|| format!("link-all: empty #[cfg_attr] in {}", at.display()))?;
        let when = when.and(&self.holds(&condition, at)?);
        if !when.is_never() {
            for part in parts {
                self.unfold(part, &when, at, metas)?;
            }
        }
        Ok(())
    }

    pub(crate) fn admits(&self, metas: &[(Meta, Cond)], at: &Path) -> LinkResult<Cond> {
        let mut admitted = Cond::always();
        for (meta, when) in metas.iter().filter(|(meta, _)| meta.path().is_ident("cfg")) {
            let predicate: Meta = meta
                .require_list()
                .and_then(syn::MetaList::parse_args)
                .map_err(|e| format!("link-all: unreadable #[cfg] in {}: {e}", at.display()))?;
            admitted = admitted.and(&when.not().or(&self.holds(&predicate, at)?));
        }
        Ok(admitted)
    }

    fn holds(&self, predicate: &Meta, at: &Path) -> LinkResult<Cond> {
        match predicate {
            Meta::Path(path) => {
                let name = path_name(path);
                Ok(if name == "test" {
                    Cond::never()
                } else {
                    Cond::when(Atom::Cfg(name))
                })
            }
            Meta::NameValue(pair) => {
                let value = lit_str(&pair.value, at)?;
                let name = path_name(&pair.path);
                if name == "feature" {
                    return Ok(self.feature(&value));
                }
                Ok(Cond::when(Atom::Cfg(format!("{name} = {value:?}"))))
            }
            Meta::List(list) => {
                let nested = list
                    .parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)
                    .map_err(|e| format!("link-all: unreadable cfg in {}: {e}", at.display()))?;
                let held = nested
                    .iter()
                    .map(|m| self.holds(m, at))
                    .collect::<LinkResult<Vec<Cond>>>()?;
                match path_name(&list.path).as_str() {
                    "all" => Ok(held.iter().fold(Cond::always(), |acc, c| acc.and(c))),
                    "any" => Ok(held.iter().fold(Cond::never(), |acc, c| acc.or(c))),
                    "not" => match held.as_slice() {
                        [single] => Ok(single.not()),
                        _ => Err(format!(
                            "link-all: cfg `not` takes exactly one predicate in {}",
                            at.display()
                        )),
                    },
                    other => Err(format!(
                        "link-all: unknown cfg predicate `{other}` in {}",
                        at.display()
                    )),
                }
            }
        }
    }
}

pub(crate) fn path_name(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

pub(crate) fn lit_str(expr: &Expr, at: &Path) -> LinkResult<String> {
    if let Expr::Lit(lit) = expr
        && let Lit::Str(text) = &lit.lit
    {
        return Ok(text.value());
    }
    Err(format!(
        "link-all: expected a string literal in {}",
        at.display()
    ))
}
