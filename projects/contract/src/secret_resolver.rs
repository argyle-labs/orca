use anyhow::Result;

pub trait SecretResolver: Send + Sync {
    fn scoped<'a>(&'a self, scope: &'a str) -> crate::BoxFuture<'a, Result<Vec<(String, String)>>>;
}

#[derive(Clone, Copy)]
pub struct SecretResolverRegistration(pub &'static dyn SecretResolver);

inventory::collect!(SecretResolverRegistration);

pub async fn scoped(scope: &str) -> Result<Vec<(String, String)>> {
    let registration = inventory::iter::<SecretResolverRegistration>
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no secret resolver is linked into this binary"))?;
    registration.0.scoped(scope).await
}
