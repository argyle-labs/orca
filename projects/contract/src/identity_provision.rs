//! `identity.provision`: creates an accepted invitee at the sign-in identity
//! provider (Pocket ID) and returns the one-time passkey-setup link. No
//! provider is registered yet, so every call reports [`ProvisionOutcome::NotAvailable`].

use std::sync::{Arc, LazyLock, RwLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionRequest {
    pub user_id: String,
    pub username: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProvisionOutcome {
    NotAvailable,
    #[schemars(description = "The link is shown to the invitee once and never stored by orca.")]
    Provisioned {
        setup_url: String,
    },
    Failed,
}

pub trait IdentityProvisioner: Send + Sync {
    fn provision<'a>(&'a self, req: &'a ProvisionRequest) -> BoxFuture<'a, anyhow::Result<String>>;
}

static PROVIDER: LazyLock<RwLock<Option<Arc<dyn IdentityProvisioner>>>> =
    LazyLock::new(|| RwLock::new(None));

pub fn register(provider: Arc<dyn IdentityProvisioner>) {
    *PROVIDER
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(provider);
}

pub async fn provision(req: &ProvisionRequest) -> ProvisionOutcome {
    let provider = PROVIDER
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(provider) = provider else {
        return ProvisionOutcome::NotAvailable;
    };
    match provider.provision(req).await {
        Ok(setup_url) => ProvisionOutcome::Provisioned { setup_url },
        Err(e) => {
            tracing::warn!(target: "audit", user_id = %req.user_id, error = %e, "identity provision failed");
            ProvisionOutcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_provider_reports_not_available() {
        let req = ProvisionRequest {
            user_id: "u1".into(),
            username: "alice".into(),
            email: None,
        };
        assert_eq!(provision(&req).await, ProvisionOutcome::NotAvailable);
    }
}
