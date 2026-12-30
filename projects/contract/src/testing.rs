use std::sync::{Mutex, PoisonError};

use anyhow::Result;

use crate::BoxFuture;
use crate::network::{NetworkSegment, ProviderSeam, WifiBroadcast};

#[derive(Debug, Default)]
pub struct FakeNetworks {
    pub name: &'static str,
    pub held: Mutex<Vec<NetworkSegment>>,
    pub calls: Mutex<Vec<String>>,
    pub fail: bool,
}

impl FakeNetworks {
    #[must_use]
    pub fn held(&self) -> Vec<NetworkSegment> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }

    fn hold(&self, change: impl FnOnce(&mut Vec<NetworkSegment>)) {
        change(&mut self.held.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

impl ProviderSeam for FakeNetworks {
    type Item = NetworkSegment;
    type Write = NetworkSegment;

    fn provider(&self) -> &str {
        self.name
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<NetworkSegment>>> {
        let held = self.held();
        Box::pin(async move { Ok(held) })
    }

    fn upsert<'a>(&'a self, write: &'a NetworkSegment) -> BoxFuture<'a, Result<()>> {
        self.record(format!("upsert {}", write.name));
        let fail = self.fail;
        if !fail {
            self.hold(|held| {
                held.retain(|n| n.name != write.name);
                held.push(write.clone());
            });
        }
        Box::pin(async move {
            if fail {
                anyhow::bail!("switch offline")
            }
            Ok(())
        })
    }

    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        self.record(format!("remove {name}"));
        self.hold(|held| held.retain(|n| n.name != name));
        Box::pin(async { Ok(()) })
    }
}

#[must_use]
pub fn iot() -> NetworkSegment {
    NetworkSegment {
        name: "iot".into(),
        vlan: Some(20),
        subnet: Some("10.0.20.0/24".into()),
        wifi: Some(WifiBroadcast {
            ssid: "things".into(),
        }),
    }
}
