use utils::secret::SecretRef;

#[orca_macros::object(
    eq,
    description = "Pass a secret by reference instead of by value: core resolves the reference before the verb runs, so the plaintext never crosses the client."
)]
#[orca(deny_unknown)]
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
