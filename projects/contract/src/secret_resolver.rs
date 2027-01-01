use anyhow::Result;

pub trait SecretResolver: Send + Sync {
    fn scoped<'a>(&'a self, scope: &'a str) -> crate::BoxFuture<'a, Result<Vec<(String, String)>>>;
}

#[derive(Clone, Copy)]
pub struct SecretResolverRegistration(pub &'static dyn SecretResolver);

impl std::fmt::Debug for SecretResolverRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretResolverRegistration")
            .finish_non_exhaustive()
    }
}

inventory::collect!(SecretResolverRegistration);

pub async fn scoped(scope: &str) -> Result<Vec<(String, String)>> {
    let registration = inventory::iter::<SecretResolverRegistration>
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no secret resolver is linked into this binary"))?;
    registration.0.scoped(scope).await
}

#[derive(Debug, Clone, Copy)]
pub struct SecretRead(pub fn(&str) -> Result<Option<String>>);

inventory::collect!(SecretRead);

pub fn read(name: &str) -> Result<Option<String>> {
    inventory::iter::<SecretRead>
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no secret reader is linked into this binary"))
        .and_then(|SecretRead(read)| read(name))
}
