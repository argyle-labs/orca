use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::secret::SecretRef;

pub const SECRET_EXTENSION: &str = "x-orca-secret";

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    description = "Pass a secret by reference instead of by value: core resolves the reference before the verb runs, so the plaintext never crosses the client."
)]
pub struct SecretRefArg {
    pub secret_ref: SecretRef,
}

pub trait SecretRefResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        secret: &'a SecretRef,
        ctx: &'a crate::ToolCtx,
    ) -> crate::BoxFuture<'a, anyhow::Result<String>>;
}
