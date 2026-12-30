use std::collections::BTreeMap;

use anyhow::Result;
use axum::Router;
use axum::http::Extensions;
use axum::routing::MethodRouter;

pub use axum;
pub use contract::resource::HttpMethod;
pub use contract::roles::RoleName;
pub use inventory;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAuth {
    Public,
    Session,
    Role(RoleName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMount {
    Api,
    Dev,
    Tools,
    Rest,
    DevServe,
}

impl RouteMount {
    #[must_use]
    pub const fn documented(self) -> bool {
        match self {
            Self::Api | Self::Tools | Self::Rest => true,
            Self::Dev | Self::DevServe => false,
        }
    }

    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Tools => "/api/v1",
            Self::Api | Self::Dev | Self::Rest | Self::DevServe => "",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RouteStates(Extensions);

impl RouteStates {
    #[must_use]
    pub fn with<T: Clone + Send + Sync + 'static>(mut self, state: T) -> Self {
        self.0.insert(state);
        self
    }

    pub fn get<T: Clone + Send + Sync + 'static>(&self) -> Result<T> {
        self.0.get::<T>().cloned().ok_or_else(|| {
            anyhow::anyhow!("route state {} is not provided", std::any::type_name::<T>())
        })
    }
}

pub type RouteResult = Result<MethodRouter>;

#[derive(Debug, Clone, Copy)]
pub struct RouteEntry {
    pub path: &'static str,
    pub method: HttpMethod,
    pub auth: RouteAuth,
    pub mount: RouteMount,
    pub name: &'static str,
    pub handler: fn(&RouteStates) -> RouteResult,
}

impl RouteEntry {
    #[must_use]
    pub fn served_path(&self) -> String {
        format!("{}{}", self.mount.prefix(), self.path)
    }
}

inventory::collect!(RouteEntry);

pub fn entries() -> impl Iterator<Item = &'static RouteEntry> {
    inventory::iter::<RouteEntry>.into_iter()
}

pub fn mounted(mount: RouteMount) -> impl Iterator<Item = &'static RouteEntry> {
    entries().filter(move |entry| entry.mount == mount)
}

#[must_use]
pub fn declared(path: &str) -> Option<&'static RouteEntry> {
    entries().find(|entry| entry.served_path() == path)
}

#[must_use]
pub fn route_by_path<S: Clone + Send + Sync + 'static>(
    routes: impl IntoIterator<Item = (&'static str, MethodRouter<S>)>,
) -> Router<S> {
    let mut paths: BTreeMap<&'static str, MethodRouter<S>> = BTreeMap::new();
    for (path, methods) in routes {
        let merged = paths
            .remove(path)
            .into_iter()
            .fold(methods, |methods, known| known.merge(methods));
        paths.insert(path, merged);
    }
    paths
        .into_iter()
        .fold(Router::new(), |router, (path, methods)| {
            router.route(path, methods)
        })
}

pub fn router(mount: RouteMount, states: &RouteStates) -> Result<Router> {
    let routes = mounted(mount)
        .map(|entry| Ok((entry.path, (entry.handler)(states)?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(route_by_path(routes))
}

#[must_use]
pub fn duplicates() -> Vec<(&'static str, HttpMethod)> {
    let mut seen: Vec<(RouteMount, &'static str, HttpMethod)> = Vec::new();
    let mut twice = Vec::new();
    for entry in entries() {
        let key = (entry.mount, entry.path, entry.method);
        if seen.contains(&key) {
            twice.push((entry.path, entry.method));
        } else {
            seen.push(key);
        }
    }
    twice
}

pub fn verify(expected: &[(&str, HttpMethod)]) -> Result<()> {
    let twice = duplicates();
    anyhow::ensure!(twice.is_empty(), "routes declared twice: {twice:?}");
    let missing: Vec<&(&str, HttpMethod)> = expected
        .iter()
        .filter(|(path, method)| {
            !entries().any(|entry| entry.served_path() == *path && entry.method == *method)
        })
        .collect();
    anyhow::ensure!(
        missing.is_empty(),
        "routes missing from the binary: {missing:?}"
    );
    Ok(())
}
