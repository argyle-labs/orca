use std::sync::{Arc, PoisonError, RwLock};

use anyhow::Result;

pub trait Named {
    fn host_name(&self) -> &str;
}

pub struct HostRegistry<T: ?Sized> {
    hosts: RwLock<Vec<Arc<T>>>,
    kind: &'static str,
    missing: &'static str,
}

impl<T: ?Sized> std::fmt::Debug for HostRegistry<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRegistry")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl<T: ?Sized + Named> HostRegistry<T> {
    #[must_use]
    pub const fn new(kind: &'static str, missing: &'static str) -> Self {
        Self {
            hosts: RwLock::new(Vec::new()),
            kind,
            missing,
        }
    }

    pub fn register(&self, host: Arc<T>) {
        let mut g = self.hosts.write().unwrap_or_else(PoisonError::into_inner);
        g.retain(|h| h.host_name() != host.host_name());
        g.push(host);
    }

    pub fn all(&self) -> Vec<Arc<T>> {
        self.hosts
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn deregister(&self, name: &str) -> bool {
        let mut g = self.hosts.write().unwrap_or_else(PoisonError::into_inner);
        let before = g.len();
        g.retain(|h| h.host_name() != name);
        before != g.len()
    }

    pub fn select(&self, name: Option<&str>) -> Result<Arc<T>> {
        let all = self.all();
        let kind = self.kind;
        match name {
            Some(n) => all.into_iter().find(|h| h.host_name() == n).ok_or_else(|| {
                crate::OrcaError::not_found(format!("no {kind} named '{n}'")).into()
            }),
            None => match all.as_slice() {
                [only] => Ok(Arc::clone(only)),
                [] => Err(crate::OrcaError::not_found(self.missing).into()),
                _ => Err(crate::OrcaError::invalid(format!(
                    "several {kind}s are registered ({}); pick one with `host`",
                    all.iter()
                        .map(|h| h.host_name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
                .into()),
            },
        }
    }
}
