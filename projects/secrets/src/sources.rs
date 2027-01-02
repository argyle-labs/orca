use std::sync::{Arc, LazyLock, RwLock};

use anyhow::{Context, Result};
use utils::sync::RwLockExt;

use crate::BACKEND_INLINE;

const LOCAL: &str = "local";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredSource {
    pub name: String,
    pub plugin: String,
    pub default: bool,
    pub fallback: Option<String>,
}

pub type SourceCatalog = Arc<dyn Fn() -> Result<Option<Vec<DeclaredSource>>> + Send + Sync>;

static CATALOG: LazyLock<RwLock<Option<SourceCatalog>>> = LazyLock::new(Default::default);

pub fn install_catalog(catalog: SourceCatalog) {
    *CATALOG.write_now() = Some(catalog);
}

fn declared() -> Result<Option<Vec<DeclaredSource>>> {
    let catalog = CATALOG.read_now().clone();
    catalog.map_or(Ok(None), |declared| {
        declared().context("the declared secrets sources could not be read")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedSource {
    pub name: String,
    pub backend: String,
}

impl ChainedSource {
    fn undeclared(name: Option<&str>) -> Self {
        let name = name.unwrap_or(BACKEND_INLINE);
        Self {
            name: name.to_owned(),
            backend: backend_of(name, name),
        }
    }
}

impl From<&DeclaredSource> for ChainedSource {
    fn from(declared: &DeclaredSource) -> Self {
        Self {
            name: declared.name.clone(),
            backend: backend_of(&declared.name, &declared.plugin),
        }
    }
}

fn backend_of(source: &str, plugin: &str) -> String {
    if [LOCAL, BACKEND_INLINE].contains(&plugin) {
        return BACKEND_INLINE.to_owned();
    }
    let registered_by_name = contract::secrets_backend::provider_epoch(source).is_some();
    if registered_by_name { source } else { plugin }.to_owned()
}

pub fn chain(source: Option<&str>) -> Result<Vec<ChainedSource>> {
    declared()?.map_or_else(
        || Ok(vec![ChainedSource::undeclared(source)]),
        |declared| declared_chain(&declared, source),
    )
}

pub fn is_local(source: Option<&str>) -> Result<bool> {
    Ok(chain(source)?
        .first()
        .is_some_and(|first| first.backend == BACKEND_INLINE))
}

fn declared_chain(declared: &[DeclaredSource], source: Option<&str>) -> Result<Vec<ChainedSource>> {
    let named = |name: &str| {
        declared
            .iter()
            .find(|s| s.name == name)
            .with_context(|| format!("`{name}` is not a declared secrets source"))
    };
    let first = match source {
        Some(name) => named(name)?,
        None => declared.iter().find(|s| s.default).context(
            "the reference names no source and no declared secrets source is the default",
        )?,
    };
    let mut chain = vec![first];
    let mut last = first;
    while let Some(name) = last.fallback.as_deref() {
        last = named(name)?;
        if chain.contains(&last) {
            break;
        }
        chain.push(last);
    }
    Ok(chain.into_iter().map(ChainedSource::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str, plugin: &str, default: bool, fallback: Option<&str>) -> DeclaredSource {
        DeclaredSource {
            name: name.to_owned(),
            plugin: plugin.to_owned(),
            default,
            fallback: fallback.map(str::to_owned),
        }
    }

    fn backends(declared: &[DeclaredSource], name: Option<&str>) -> Vec<String> {
        declared_chain(declared, name)
            .unwrap()
            .into_iter()
            .map(|s| s.backend)
            .collect()
    }

    #[test]
    fn a_reference_follows_its_source_then_the_fallbacks_once_each() {
        let declared = [
            source("local", "local", false, None),
            source("vault", "vault-plugin", true, Some("local")),
            source("ring-a", "a", false, Some("ring-b")),
            source("ring-b", "b", false, Some("ring-a")),
        ];
        assert_eq!(backends(&declared, None), ["vault-plugin", "inline"]);
        assert_eq!(backends(&declared, Some("local")), ["inline"]);
        assert_eq!(backends(&declared, Some("ring-a")), ["a", "b"]);
    }

    #[test]
    fn an_undeclared_source_or_a_missing_default_is_an_error() {
        let declared = [source("vault", "vault", false, Some("gone"))];
        for name in [None, Some("other"), Some("vault")] {
            assert!(declared_chain(&declared, name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn without_declarations_a_source_is_a_registered_backend_and_the_default_is_local() {
        assert_eq!(ChainedSource::undeclared(None).backend, "inline");
        assert_eq!(ChainedSource::undeclared(Some("local")).backend, "inline");
        assert_eq!(
            ChainedSource::undeclared(Some("onepassword")).backend,
            "onepassword"
        );
    }
}
