use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

#[async_trait::async_trait]
pub trait SecretsBackend: Send + Sync {
    fn name(&self) -> &str;

    async fn resolve(&self, ref_path: &str) -> Result<String>;

    async fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::read_only()
    }

    async fn put(&self, _ref_path: &str, _value: &str) -> Result<()> {
        anyhow::bail!("secrets backend '{}' does not support put", self.name())
    }

    async fn restore_previous(&self, _ref_path: &str) -> Result<()> {
        anyhow::bail!("secrets backend '{}' does not support restore", self.name())
    }

    async fn create(&self, _ref_path: &str, _value: &str) -> Result<()> {
        anyhow::bail!("secrets backend '{}' does not support create", self.name())
    }

    async fn item(&self, _ref_path: &str) -> Result<BTreeMap<String, String>> {
        anyhow::bail!(
            "secrets backend '{}' does not support item reads",
            self.name()
        )
    }

    async fn schemes(&self) -> Vec<String> {
        self.capabilities().await.schemes
    }

    async fn ref_scope(&self, _ref_path: &str) -> Result<Vec<String>> {
        anyhow::bail!(
            "secrets backend '{}' does not declare reference scopes",
            self.name()
        )
    }
}

#[derive::orca_struct(eq)]
#[orca(tag = "state")]
pub enum Capability {
    Available,
    Unavailable { reason: String },
    Unsupported,
}

impl Capability {
    #[must_use]
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }
}

#[derive::orca_struct(eq)]
pub struct BackendCapabilities {
    pub resolve: Capability,
    pub put: Capability,
    pub restore: Capability,
    #[orca(default)]
    pub schemes: Vec<String>,
}

impl BackendCapabilities {
    #[must_use]
    pub const fn read_only() -> Self {
        Self {
            resolve: Capability::Available,
            put: Capability::Unsupported,
            restore: Capability::Unsupported,
            schemes: Vec::new(),
        }
    }

    #[must_use]
    pub const fn writable() -> Self {
        Self {
            resolve: Capability::Available,
            put: Capability::Available,
            restore: Capability::Available,
            schemes: Vec::new(),
        }
    }

    pub fn write_unavailable(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            resolve: Capability::Available,
            put: Capability::Unavailable {
                reason: reason.clone(),
            },
            restore: Capability::Unavailable { reason },
            schemes: Vec::new(),
        }
    }
}

type Registered = (Arc<dyn SecretsBackend>, String);

static GLOBAL: LazyLock<RwLock<Vec<Registered>>> = LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn SecretsBackend>) -> Result<()> {
    let name = provider.name().to_owned();
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    if g.iter().any(|(p, _)| p.name() == name) {
        anyhow::bail!("secrets backend '{name}' is already registered");
    }
    g.push((provider, utils::id::new()));
    drop(g);
    Ok(())
}

pub fn providers() -> Vec<Arc<dyn SecretsBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(p, _)| Arc::clone(p))
        .collect()
}

pub fn provider_epoch(name: &str) -> Option<String> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(p, _)| p.name() == name)
        .map(|(_, e)| e.clone())
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|(p, _)| p.name() != name);
    before != g.len()
}

pub async fn resolve(backend_kind: &str, ref_path: &str) -> Result<String> {
    find(backend_kind)?.resolve(ref_path).await
}

fn find(backend_kind: &str) -> Result<Arc<dyn SecretsBackend>> {
    providers()
        .into_iter()
        .find(|p| p.name() == backend_kind)
        .ok_or_else(|| {
            anyhow::anyhow!("no secrets backend '{backend_kind}' is registered on this host")
        })
}

pub async fn item(backend_kind: &str, ref_path: &str) -> Result<BTreeMap<String, String>> {
    find(backend_kind)?.item(ref_path).await
}

pub async fn ref_scope(backend_kind: &str, ref_path: &str) -> Result<Vec<String>> {
    find(backend_kind)?.ref_scope(ref_path).await
}

pub const RESERVED_SCHEMES: &[&str] = &[
    "http",
    "https",
    "ftp",
    "file",
    "ws",
    "wss",
    "postgres",
    "postgresql",
    "mysql",
    "redis",
    "mongodb",
    "s3",
    "ssh",
    "git",
];

fn validate_scheme(scheme: &str) -> Result<()> {
    if RESERVED_SCHEMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(scheme))
    {
        anyhow::bail!("'{scheme}' is a well-known URL scheme and cannot name a secrets backend");
    }
    Ok(())
}

pub async fn registered_schemes() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for provider in providers() {
        for scheme in provider.schemes().await {
            match validate_scheme(&scheme) {
                Ok(()) => out.push((scheme, provider.name().to_owned())),
                Err(e) => tracing::warn!(backend = %provider.name(), "{e:#}"),
            }
        }
    }
    out
}

pub async fn secret_ref_schemes() -> scrub::SchemeSet {
    scrub::SchemeSet::new(
        registered_schemes()
            .await
            .into_iter()
            .map(|(scheme, _)| scheme),
    )
}

pub async fn find_by_scheme(scheme: &str) -> Result<Arc<dyn SecretsBackend>> {
    validate_scheme(scheme)?;
    for provider in providers() {
        if provider.schemes().await.iter().any(|s| s == scheme) {
            return Ok(provider);
        }
    }
    anyhow::bail!("no secrets backend for scheme '{scheme}' is registered on this host")
}

pub async fn capabilities(backend_kind: &str) -> Result<BackendCapabilities> {
    Ok(find(backend_kind)?.capabilities().await)
}

pub async fn put(backend_kind: &str, ref_path: &str, value: &str) -> Result<()> {
    let provider = find(backend_kind)?;
    match provider.capabilities().await.put {
        Capability::Available => provider.put(ref_path, value).await,
        Capability::Unavailable { reason } => {
            anyhow::bail!("secrets backend '{backend_kind}' write unavailable: {reason}")
        }
        Capability::Unsupported => {
            anyhow::bail!("secrets backend '{backend_kind}' does not support put")
        }
    }
}

pub async fn create(backend_kind: &str, ref_path: &str, value: &str) -> Result<()> {
    find(backend_kind)?.create(ref_path, value).await
}

pub async fn restore_previous(backend_kind: &str, ref_path: &str) -> Result<()> {
    let provider = find(backend_kind)?;
    match provider.capabilities().await.restore {
        Capability::Available => provider.restore_previous(ref_path).await,
        Capability::Unavailable { reason } => {
            anyhow::bail!("secrets backend '{backend_kind}' restore unavailable: {reason}")
        }
        Capability::Unsupported => {
            anyhow::bail!("secrets backend '{backend_kind}' does not support restore")
        }
    }
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub const RESOLVE_OP: &str = "resolve";

pub const CAPABILITIES_OP: &str = "capabilities";

pub const PUT_OP: &str = "put";

pub const RESTORE_OP: &str = "restore";

pub const CREATE_OP: &str = "create";

pub const ITEM_OP: &str = "item";

pub const REF_SCOPE_OP: &str = "ref_scope";

pub async fn dispatch_op(
    backend: &dyn SecretsBackend,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        RESOLVE_OP => {
            let ref_path = args
                .get("ref_path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| op_error("resolve args missing string field 'ref_path'"))?;
            let value = backend.resolve(ref_path).await.map_err(op_failed)?;
            encode_reply(&value)
        }
        CAPABILITIES_OP => {
            let mut caps = backend.capabilities().await;
            if caps.schemes.is_empty() {
                caps.schemes = backend.schemes().await;
            }
            encode_reply(&caps)
        }
        PUT_OP | CREATE_OP => {
            let ref_path = str_arg(&args, "ref_path")
                .ok_or_else(|| op_error(format!("{op} args missing string field 'ref_path'")))?;
            let value = str_arg(&args, "value")
                .ok_or_else(|| op_error(format!("{op} args missing string field 'value'")))?;
            let written = if op == PUT_OP {
                backend.put(ref_path, value).await
            } else {
                backend.create(ref_path, value).await
            };
            written.map(|()| JsonRpcValue::Null).map_err(op_failed)
        }
        RESTORE_OP => {
            let ref_path = str_arg(&args, "ref_path")
                .ok_or_else(|| op_error("restore args missing string field 'ref_path'"))?;
            backend
                .restore_previous(ref_path)
                .await
                .map(|()| JsonRpcValue::Null)
                .map_err(op_failed)
        }
        ITEM_OP => {
            let ref_path = str_arg(&args, "ref_path")
                .ok_or_else(|| op_error("item args missing string field 'ref_path'"))?;
            let fields = backend.item(ref_path).await.map_err(op_failed)?;
            encode_reply(&fields)
        }
        REF_SCOPE_OP => {
            let ref_path = str_arg(&args, "ref_path")
                .ok_or_else(|| op_error("ref_scope args missing string field 'ref_path'"))?;
            let scope = backend.ref_scope(ref_path).await.map_err(op_failed)?;
            encode_reply(&scope)
        }
        other => Err(op_error(format!(
            "secrets backend has no operation '{other}'"
        ))),
    }
}

fn str_arg<'a>(args: &'a JsonRpcValue, field: &str) -> Option<&'a str> {
    args.get(field).and_then(|v| v.as_str())
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(SecretsBackendProxy { name, invoke }))
}

#[cfg(feature = "in-process")]
struct SecretsBackendProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
#[async_trait::async_trait]
impl SecretsBackend for SecretsBackendProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn resolve(&self, ref_path: &str) -> Result<String> {
        let out = self
            .call(RESOLVE_OP, serde_json::json!({ "ref_path": ref_path }))
            .await?;
        let value: String = serde_json::from_value(out).map_err(|e| {
            anyhow::anyhow!("secrets_backend '{}' returned invalid JSON: {e}", self.name)
        })?;
        Ok(value)
    }

    async fn capabilities(&self) -> BackendCapabilities {
        match self.call(CAPABILITIES_OP, serde_json::json!({})).await {
            Ok(out) => serde_json::from_value(out).unwrap_or_else(|e| {
                BackendCapabilities::write_unavailable(format!(
                    "invalid capabilities response: {e}"
                ))
            }),
            Err(e) => BackendCapabilities::write_unavailable(format!("{e:#}")),
        }
    }

    async fn put(&self, ref_path: &str, value: &str) -> Result<()> {
        self.write(PUT_OP, ref_path, value).await
    }

    async fn create(&self, ref_path: &str, value: &str) -> Result<()> {
        self.write(CREATE_OP, ref_path, value).await
    }

    async fn restore_previous(&self, ref_path: &str) -> Result<()> {
        self.call(RESTORE_OP, serde_json::json!({ "ref_path": ref_path }))
            .await
            .map(drop)
            .map_err(|e| anyhow::anyhow!(scrub::redact_values(&format!("{e:#}"), &[])))
    }

    async fn item(&self, ref_path: &str) -> Result<BTreeMap<String, String>> {
        let out = self
            .call(ITEM_OP, serde_json::json!({ "ref_path": ref_path }))
            .await?;
        serde_json::from_value(out).map_err(|e| {
            anyhow::anyhow!(
                "secrets_backend '{}' returned an invalid item: {e}",
                self.name
            )
        })
    }

    async fn ref_scope(&self, ref_path: &str) -> Result<Vec<String>> {
        let out = self
            .call(REF_SCOPE_OP, serde_json::json!({ "ref_path": ref_path }))
            .await?;
        serde_json::from_value(out).map_err(|e| {
            anyhow::anyhow!(
                "secrets_backend '{}' returned an invalid ref scope: {e}",
                self.name
            )
        })
    }
}

#[cfg(feature = "in-process")]
impl SecretsBackendProxy {
    async fn write(&self, op: &'static str, ref_path: &str, value: &str) -> Result<()> {
        self.call(
            op,
            serde_json::json!({ "ref_path": ref_path, "value": value }),
        )
        .await
        .map(drop)
        .map_err(|e| anyhow::anyhow!(scrub::redact_values(&format!("{e:#}"), &[value])))
    }

    async fn call(&self, op: &'static str, args: JsonRpcValue) -> Result<JsonRpcValue> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let call = crate::invocation_scope::capture("secrets_backend", &name);
        tokio::task::spawn_blocking(move || invoke(op, args, call))
            .await
            .map_err(|e| anyhow::anyhow!("secrets_backend '{name}' invoke task panicked: {e}"))?
            .map_err(|e| {
                anyhow::anyhow!(
                    "secrets_backend '{}' {op} failed: {}",
                    self.name,
                    crate::render_invoke_error(&e)
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        name: &'static str,
        caps: BackendCapabilities,
        value: Mutex<(String, Option<String>)>,
    }

    impl Fake {
        fn new(name: &'static str, caps: BackendCapabilities) -> Arc<Self> {
            Arc::new(Self {
                name,
                caps,
                value: Mutex::new(("old".into(), None)),
            })
        }
    }

    #[async_trait::async_trait]
    impl SecretsBackend for Fake {
        fn name(&self) -> &str {
            self.name
        }
        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            Ok(self.value.lock().unwrap().0.clone())
        }
        async fn capabilities(&self) -> BackendCapabilities {
            self.caps.clone()
        }
        async fn put(&self, _ref_path: &str, value: &str) -> Result<()> {
            let mut v = self.value.lock().unwrap();
            let prev = std::mem::replace(&mut v.0, value.to_owned());
            v.1 = Some(prev);
            drop(v);
            Ok(())
        }
        async fn restore_previous(&self, _ref_path: &str) -> Result<()> {
            let mut v = self.value.lock().unwrap();
            let prev = v.1.take().ok_or_else(|| anyhow::anyhow!("no previous"))?;
            v.0 = prev;
            drop(v);
            Ok(())
        }
    }

    struct ReadOnly;

    #[async_trait::async_trait]
    impl SecretsBackend for ReadOnly {
        fn name(&self) -> &'static str {
            "contract-test-readonly"
        }
        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            Ok("v".into())
        }
    }

    #[tokio::test]
    async fn put_then_restore_round_trips_through_the_registry() {
        let kind = "contract-test-writable";
        register_provider(Fake::new(kind, BackendCapabilities::writable())).unwrap();
        put(kind, "r", "new").await.unwrap();
        assert_eq!(resolve(kind, "r").await.unwrap(), "new");
        restore_previous(kind, "r").await.unwrap();
        assert_eq!(resolve(kind, "r").await.unwrap(), "old");
        assert!(deregister_provider(kind));
    }

    #[tokio::test]
    async fn put_is_refused_when_write_is_unavailable() {
        let kind = "contract-test-unavailable";
        let fake = Fake::new(
            kind,
            BackendCapabilities::write_unavailable("read-only token"),
        );
        register_provider(Arc::<Fake>::clone(&fake)).unwrap();
        let err = put(kind, "r", "new").await.unwrap_err().to_string();
        assert!(err.contains("write unavailable: read-only token"), "{err}");
        assert_eq!(fake.value.lock().unwrap().0, "old");
        assert!(restore_previous(kind, "r").await.is_err());
        assert!(deregister_provider(kind));
    }

    #[test]
    fn duplicate_backend_name_is_refused() {
        let kind = "contract-test-dup";
        register_provider(Fake::new(kind, BackendCapabilities::writable())).unwrap();
        let err = register_provider(Fake::new(kind, BackendCapabilities::read_only()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("already registered"), "{err}");
        let first = provider_epoch(kind).unwrap();
        assert!(deregister_provider(kind));
        assert_eq!(provider_epoch(kind), None);
        register_provider(Fake::new(kind, BackendCapabilities::read_only())).unwrap();
        assert_ne!(provider_epoch(kind).unwrap(), first);
        assert!(deregister_provider(kind));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_put_error_never_echoes_the_value() {
        let proxy = SecretsBackendProxy {
            name: "contract-test-scrub".into(),
            invoke: Arc::new(|_op, args, _call| {
                Err(serde_json::json!(format!("rejected {}", args["value"])))
            }),
        };
        let err = proxy
            .put("r", "hunter2-secret")
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("hunter2-secret"), "{err}");
        assert!(err.contains(scrub::REDACTED), "{err}");
    }

    #[tokio::test]
    async fn default_backend_is_read_only() {
        register_provider(Arc::new(ReadOnly)).unwrap();
        let caps = capabilities("contract-test-readonly").await.unwrap();
        assert_eq!(caps, BackendCapabilities::read_only());
        let err = put("contract-test-readonly", "r", "x").await.unwrap_err();
        assert!(err.to_string().contains("does not support put"), "{err}");
        assert!(deregister_provider("contract-test-readonly"));
    }

    struct ItemBackend;

    #[async_trait::async_trait]
    impl SecretsBackend for ItemBackend {
        fn name(&self) -> &'static str {
            "contract-test-item"
        }
        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            Ok("v".into())
        }
        async fn item(&self, ref_path: &str) -> Result<BTreeMap<String, String>> {
            Ok(BTreeMap::from([("path".to_owned(), ref_path.to_owned())]))
        }
        async fn schemes(&self) -> Vec<String> {
            vec!["contract-test-item".into()]
        }
        async fn ref_scope(&self, ref_path: &str) -> Result<Vec<String>> {
            Ok(ref_path.split('/').map(str::to_owned).collect())
        }
    }

    #[tokio::test]
    async fn schemes_and_ref_scope_cross_the_dispatch_seam() {
        let caps = dispatch_op(&ItemBackend, CAPABILITIES_OP, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(caps["schemes"], serde_json::json!(["contract-test-item"]));
        let decoded: BackendCapabilities = serde_json::from_value(caps).unwrap();
        assert_eq!(decoded.schemes, vec!["contract-test-item"]);
        let scope = dispatch_op(
            &ItemBackend,
            REF_SCOPE_OP,
            serde_json::json!({ "ref_path": "v/i" }),
        )
        .await
        .unwrap();
        assert_eq!(scope, serde_json::json!(["v", "i"]));
        assert!(
            dispatch_op(
                &ReadOnly,
                REF_SCOPE_OP,
                serde_json::json!({ "ref_path": "v/i" })
            )
            .await
            .is_err()
        );
        let legacy: BackendCapabilities = serde_json::from_value(serde_json::json!({
            "resolve": { "state": "available" },
            "put": { "state": "unsupported" },
            "restore": { "state": "unsupported" }
        }))
        .unwrap();
        assert!(legacy.schemes.is_empty());
    }

    struct HttpsBackend;

    #[async_trait::async_trait]
    impl SecretsBackend for HttpsBackend {
        fn name(&self) -> &'static str {
            "contract-test-https"
        }
        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            Ok("v".into())
        }
        async fn schemes(&self) -> Vec<String> {
            vec!["https".into(), "contract-test-https-ok".into()]
        }
    }

    #[tokio::test]
    async fn well_known_url_schemes_never_register() {
        for scheme in RESERVED_SCHEMES {
            assert!(validate_scheme(scheme).is_err(), "{scheme}");
        }
        assert!(validate_scheme("HTTPS").is_err());
        assert!(validate_scheme("op").is_ok());
        register_provider(Arc::new(HttpsBackend)).unwrap();
        let schemes = registered_schemes().await;
        let https_refused = find_by_scheme("https").await.is_err();
        assert!(deregister_provider("contract-test-https"));
        assert!(!schemes.iter().any(|(s, _)| s == "https"));
        assert!(schemes.iter().any(|(s, _)| s == "contract-test-https-ok"));
        assert!(https_refused);
    }

    #[tokio::test]
    async fn find_by_scheme_locates_the_declaring_backend() {
        register_provider(Arc::new(ItemBackend)).unwrap();
        let found = find_by_scheme("contract-test-item")
            .await
            .map(|p| p.name().to_owned());
        let missing = find_by_scheme("contract-test-none").await.is_err();
        let listed = registered_schemes().await;
        assert!(deregister_provider("contract-test-item"));
        assert_eq!(found.unwrap(), "contract-test-item");
        assert!(missing);
        assert!(listed.contains(&(
            "contract-test-item".to_owned(),
            "contract-test-item".to_owned()
        )));
    }

    #[tokio::test]
    async fn dispatch_op_serves_item_reads() {
        let out = dispatch_op(
            &ItemBackend,
            ITEM_OP,
            serde_json::json!({ "ref_path": "op://v/i" }),
        )
        .await
        .unwrap();
        assert_eq!(out, serde_json::json!({ "path": "op://v/i" }));
        let err = dispatch_op(
            &ReadOnly,
            ITEM_OP,
            serde_json::json!({ "ref_path": "op://v/i" }),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("does not support item reads"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn dispatch_op_serves_write_ops() {
        let fake = Fake::new("contract-test-dispatch", BackendCapabilities::writable());
        let caps = dispatch_op(fake.as_ref(), CAPABILITIES_OP, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_value::<BackendCapabilities>(caps).unwrap(),
            BackendCapabilities::writable()
        );
        dispatch_op(
            fake.as_ref(),
            PUT_OP,
            serde_json::json!({ "ref_path": "r", "value": "new" }),
        )
        .await
        .unwrap();
        assert_eq!(fake.value.lock().unwrap().0, "new");
        dispatch_op(
            fake.as_ref(),
            RESTORE_OP,
            serde_json::json!({ "ref_path": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(fake.value.lock().unwrap().0, "old");
        assert!(
            dispatch_op(
                fake.as_ref(),
                PUT_OP,
                serde_json::json!({ "ref_path": "r" })
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn create_defaults_to_unsupported_and_dispatches_to_the_backend() {
        let err = ReadOnly.create("r", "v").await.unwrap_err().to_string();
        assert!(err.contains("does not support create"), "{err}");
        let err = dispatch_op(
            &ReadOnly,
            CREATE_OP,
            serde_json::json!({ "ref_path": "r", "value": "v" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("does not support create"), "{err}");
        assert!(
            dispatch_op(&ReadOnly, CREATE_OP, serde_json::json!({ "ref_path": "r" }))
                .await
                .unwrap_err()
                .to_string()
                .contains("create args missing")
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_create_never_echoes_the_value_in_its_error() {
        let invoke: InvokeThunk = Arc::new(|_op, args, _call| {
            Err(serde_json::json!(format!("rejected {}", args["value"])))
        });
        let proxy = SecretsBackendProxy {
            name: "contract-test-create-proxy".into(),
            invoke,
        };
        let err = proxy.create("r", "hunter2").await.unwrap_err().to_string();
        assert!(!err.contains("hunter2"), "{err}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_without_write_ops_reports_unavailable_with_reason() {
        let invoke: InvokeThunk = Arc::new(|op, _args, _call| match op {
            RESOLVE_OP => Ok(serde_json::json!("v")),
            other => Err(serde_json::json!(format!("no tool '{other}'"))),
        });
        let proxy = SecretsBackendProxy {
            name: "contract-test-proxy".into(),
            invoke,
        };
        let caps = proxy.capabilities().await;
        assert_eq!(caps.resolve, Capability::Available);
        match &caps.put {
            Capability::Unavailable { reason } => {
                assert!(reason.contains("no tool 'capabilities'"), "{reason}");
            }
            other @ (Capability::Available | Capability::Unsupported) => {
                panic!("expected unavailable, got {other:?}")
            }
        }
        assert!(matches!(caps.restore, Capability::Unavailable { .. }));

        let bad: InvokeThunk = Arc::new(|_op, _args, _call| Ok(serde_json::json!(42)));
        let proxy = SecretsBackendProxy {
            name: "contract-test-proxy-bad".into(),
            invoke: bad,
        };
        match proxy.capabilities().await.put {
            Capability::Unavailable { reason } => {
                assert!(reason.contains("invalid capabilities response"), "{reason}");
            }
            other @ (Capability::Available | Capability::Unsupported) => {
                panic!("expected unavailable, got {other:?}")
            }
        }

        register_from_def(
            "contract-test-proxy-reg".into(),
            Arc::new(|op, _a, _c| Err(serde_json::json!(format!("no tool '{op}'")))),
        )
        .unwrap();
        let err = put("contract-test-proxy-reg", "r", "x").await.unwrap_err();
        assert!(err.to_string().contains("write unavailable"), "{err}");
        assert!(deregister_provider("contract-test-proxy-reg"));
    }

    #[test]
    fn capability_serializes_with_a_state_tag() {
        let v = serde_json::to_value(BackendCapabilities::write_unavailable("ro")).unwrap();
        assert_eq!(v["put"]["state"], "unavailable");
        assert_eq!(v["put"]["reason"], "ro");
        assert_eq!(v["resolve"]["state"], "available");
    }
}
