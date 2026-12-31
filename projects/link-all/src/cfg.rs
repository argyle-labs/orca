use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{Attribute, Expr, Lit, Meta};

use crate::Result;

#[derive(Debug, Clone, Default)]
pub struct BuildEnv {
    features: BTreeSet<String>,
    cfg: BTreeMap<String, BTreeSet<String>>,
    target: String,
}

impl BuildEnv {
    pub fn from_cargo(
        features: &[(String, OsString)],
        cfg: &[(String, OsString)],
        target: &str,
    ) -> Result<Self> {
        let features = features
            .iter()
            .filter_map(|(key, _)| key.strip_prefix("CARGO_FEATURE_"))
            .map(str::to_owned)
            .collect();
        let mut values = BTreeMap::new();
        for (key, value) in cfg {
            let Some(name) = key.strip_prefix("CARGO_CFG_") else {
                return Err(format!("link-all: {key} is not a CARGO_CFG_ variable"));
            };
            let value = value
                .to_str()
                .ok_or_else(|| format!("link-all: {key} is not UTF-8"))?;
            values.insert(
                name.to_ascii_lowercase(),
                value
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect(),
            );
        }
        Ok(Self {
            features,
            cfg: values,
            target: target.to_owned(),
        })
    }

    pub(crate) fn enables(&self, feature: &str) -> bool {
        self.features
            .contains(&feature.to_ascii_uppercase().replace('-', "_"))
    }

    pub(crate) fn targets(&self, key: &str, at: &Path) -> Result<bool> {
        if !key.starts_with("cfg(") {
            return Ok(key == self.target);
        }
        let unreadable = |e: syn::Error| {
            format!(
                "link-all: unreadable target `{key}` in {}: {e}",
                at.display()
            )
        };
        let meta: Meta = syn::parse_str(key).map_err(unreadable)?;
        let predicate: Meta = meta
            .require_list()
            .map_err(unreadable)?
            .parse_args()
            .map_err(unreadable)?;
        Cfg::new(self, &BTreeSet::new()).holds(&predicate, at)
    }
}

pub(crate) struct Cfg<'a> {
    env: &'a BuildEnv,
    features: &'a BTreeSet<String>,
}

impl<'a> Cfg<'a> {
    pub(crate) const fn new(env: &'a BuildEnv, features: &'a BTreeSet<String>) -> Self {
        Self { env, features }
    }

    pub(crate) fn has_feature(&self, feature: &str) -> bool {
        self.features.contains(feature)
    }

    pub(crate) fn admits(&self, attrs: &[Attribute], at: &Path) -> Result<bool> {
        for attr in attrs.iter().filter(|attr| attr.path().is_ident("cfg")) {
            let predicate: Meta = attr
                .parse_args()
                .map_err(|e| format!("link-all: unreadable #[cfg] in {}: {e}", at.display()))?;
            if !self.holds(&predicate, at)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn holds(&self, predicate: &Meta, at: &Path) -> Result<bool> {
        match predicate {
            Meta::Path(path) => Ok(self.env.cfg.contains_key(&path_name(path))),
            Meta::NameValue(pair) => {
                let value = lit_str(&pair.value, at)?;
                let name = path_name(&pair.path);
                if name == "feature" {
                    return Ok(self.has_feature(&value));
                }
                Ok(self
                    .env
                    .cfg
                    .get(&name)
                    .is_some_and(|values| values.contains(&value)))
            }
            Meta::List(list) => {
                let nested = list
                    .parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)
                    .map_err(|e| format!("link-all: unreadable cfg in {}: {e}", at.display()))?;
                let held = nested
                    .iter()
                    .map(|m| self.holds(m, at))
                    .collect::<Result<Vec<bool>>>()?;
                match path_name(&list.path).as_str() {
                    "all" => Ok(held.iter().all(|h| *h)),
                    "any" => Ok(held.iter().any(|h| *h)),
                    "not" => Ok(!held.iter().all(|h| *h)),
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

pub(crate) fn lit_str(expr: &Expr, at: &Path) -> Result<String> {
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
