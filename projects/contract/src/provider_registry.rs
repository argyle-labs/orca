use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use thiserror::Error;

pub trait NamedProvider: Send + Sync {
    fn provider_name(&self) -> &str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderChange {
    Registered,
    Deregistered,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProviderRegistryError {
    #[error("provider name `{0}` may not contain '.'")]
    DottedName(String),
    #[error("provider `{name}` is already registered by plugin `{owner}`")]
    HeldByAnotherPlugin { name: String, owner: String },
}

type ChangeHook = fn(ProviderChange, &str);

struct Registered<P: ?Sized> {
    owner: String,
    provider: Arc<P>,
}

pub struct ProviderRegistry<P: ?Sized> {
    entries: RwLock<Vec<Registered<P>>>,
    hooks: RwLock<Vec<ChangeHook>>,
}

impl<P: NamedProvider + ?Sized> ProviderRegistry<P> {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            entries: RwLock::new(Vec::new()),
            hooks: RwLock::new(Vec::new()),
        }
    }

    pub fn register(&self, owner: &str, provider: Arc<P>) -> Result<(), ProviderRegistryError> {
        let name = provider.provider_name().to_owned();
        if name.contains('.') {
            return Err(ProviderRegistryError::DottedName(name));
        }
        {
            let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
            match entries
                .iter_mut()
                .find(|e| e.provider.provider_name() == name)
            {
                Some(held) if held.owner != owner => {
                    return Err(ProviderRegistryError::HeldByAnotherPlugin {
                        name,
                        owner: held.owner.clone(),
                    });
                }
                Some(held) => held.provider = provider,
                None => entries.push(Registered {
                    owner: owner.to_owned(),
                    provider,
                }),
            }
        }
        self.notify(ProviderChange::Registered, &name);
        Ok(())
    }

    pub fn providers(&self) -> Vec<Arc<P>> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|e| Arc::clone(&e.provider))
            .collect()
    }

    pub fn deregister(&self, name: &str) -> bool {
        let removed = {
            let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
            let before = entries.len();
            entries.retain(|e| e.provider.provider_name() != name);
            before != entries.len()
        };
        if removed {
            self.notify(ProviderChange::Deregistered, name);
        }
        removed
    }

    pub fn subscribe(&self, hook: ChangeHook) {
        self.hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(hook);
    }

    fn notify(&self, change: ProviderChange, name: &str) {
        let hooks = self
            .hooks
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for hook in hooks {
            hook(change, name);
        }
    }
}

impl<P: NamedProvider + ?Sized> fmt::Debug for ProviderRegistry<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        f.debug_list()
            .entries(entries.iter().map(|e| e.provider.provider_name()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Named(&'static str, u8);

    impl NamedProvider for Named {
        fn provider_name(&self) -> &str {
            self.0
        }
    }

    static SEEN: Mutex<Vec<(ProviderChange, String)>> = Mutex::new(Vec::new());

    fn record(change: ProviderChange, name: &str) {
        SEEN.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((change, name.to_owned()));
    }

    #[test]
    fn the_owning_plugin_replaces_its_provider_and_another_plugin_is_refused() {
        let registry: ProviderRegistry<Named> = ProviderRegistry::empty();
        registry
            .register("plugin-a", Arc::new(Named("router", 1)))
            .unwrap();
        registry
            .register("plugin-a", Arc::new(Named("router", 2)))
            .unwrap();
        assert_eq!(
            registry.register("plugin-b", Arc::new(Named("router", 3))),
            Err(ProviderRegistryError::HeldByAnotherPlugin {
                name: "router".into(),
                owner: "plugin-a".into(),
            })
        );
        let held = registry.providers();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].1, 2);
        assert!(registry.deregister("router"));
        assert!(!registry.deregister("router"));
        assert!(registry.providers().is_empty());
    }

    #[test]
    fn a_dotted_provider_name_is_refused() {
        let registry: ProviderRegistry<Named> = ProviderRegistry::empty();
        assert_eq!(
            registry.register("plugin-a", Arc::new(Named("router.list", 1))),
            Err(ProviderRegistryError::DottedName("router.list".into()))
        );
        assert!(registry.providers().is_empty());
    }

    #[test]
    fn subscribers_hear_every_register_and_deregister() {
        let registry: ProviderRegistry<Named> = ProviderRegistry::empty();
        registry.subscribe(record);
        registry
            .register("plugin-a", Arc::new(Named("hooked", 1)))
            .unwrap();
        assert!(matches!(
            registry.register("plugin-b", Arc::new(Named("hooked", 2))),
            Err(ProviderRegistryError::HeldByAnotherPlugin { .. })
        ));
        registry.deregister("hooked");
        registry.deregister("hooked");
        assert_eq!(
            *SEEN.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                (ProviderChange::Registered, "hooked".to_owned()),
                (ProviderChange::Deregistered, "hooked".to_owned()),
            ]
        );
    }
}
