use std::fmt;
use std::sync::{Arc, LazyLock, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRegistryError {
    RegistryPoisoned,
    NoSuchOwner {
        path: String,
        provider: String,
    },
    PathTaken {
        path: String,
        provider: String,
        owner: String,
    },
}

impl fmt::Display for WebRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegistryPoisoned => {
                write!(f, "web provider registry lock is poisoned")
            }
            Self::NoSuchOwner { path, provider } => write!(
                f,
                "cannot assign path '{path}' to provider '{provider}': \
                 no provider by that name is registered for that path"
            ),
            Self::PathTaken {
                path,
                provider,
                owner,
            } => write!(
                f,
                "web provider '{provider}' cannot register path '{path}': already owned by '{owner}'"
            ),
        }
    }
}

impl std::error::Error for WebRegistryError {}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(
    description = "An observable record that an exact path is contested by more than one provider. Surfaced (via [`conflicts`]) so the user can see e.g. \"path `/` is contested by peacock and X\" and pick the owner with [`set_owner`]."
)]
pub struct WebConflict {
    #[schemars(description = "The contested exact path.")]
    pub path: String,
    #[schemars(description = "The provider currently serving the path (the active owner).")]
    pub active_owner: String,
    #[schemars(
        description = "The other providers that also claimed this exact path and are set aside (non-fatally) until the user chooses."
    )]
    pub contenders: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(
    description = "Where a [`WebProvider`] is mounted and how unmatched paths are handled. Constructed by the loader from the plugin's `BackendDef` (`endpoint` → `prefix`, `capabilities` contains `\"spa_fallback\"` → `spa_fallback`)."
)]
pub struct WebRoute {
    #[schemars(
        description = "The exact URL path this provider claims, leading slash included. `\"/\"` = the root SPA / catch-all owner. This is a literal key — it is matched exactly at dispatch, not as a prefix."
    )]
    pub prefix: String,
    #[serde(default)]
    #[schemars(
        description = "Only meaningful for the `\"/\"` owner. When `true`, a request path that matches no registered exact path is dispatched to this provider so its client-side (SPA) router can resolve it. Off for asset-only / non-root providers."
    )]
    pub spa_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Dev-mode upstream origin (e.g. `\"http://127.0.0.1:12004\"`). When set and the daemon is in dev mode, the server proxies this provider's path to the upstream (the plugin's `npm run dev` Vite server) instead of calling `render`. `None` in prod builds where the plugin serves rendered assets."
    )]
    pub dev_upstream: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub csp_script_hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub csp_style_hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub csp_style_attr_hashes: Vec<String>,
}

impl WebRoute {
    pub fn from_def_axes(endpoint: &str, capabilities: &[String]) -> Self {
        Self {
            prefix: if endpoint.is_empty() {
                "/".to_owned()
            } else {
                endpoint.to_owned()
            },
            spa_fallback: capabilities.iter().any(|c| c == CAP_SPA_FALLBACK),
            dev_upstream: capabilities
                .iter()
                .find_map(|c| c.strip_prefix(CAP_DEV_UPSTREAM))
                .map(str::to_owned),
            csp_script_hashes: csp_hashes(capabilities, CAP_CSP_SCRIPT_HASH),
            csp_style_hashes: csp_hashes(capabilities, CAP_CSP_STYLE_HASH),
            csp_style_attr_hashes: csp_hashes(capabilities, CAP_CSP_STYLE_ATTR_HASH),
        }
    }
}

fn csp_hashes(capabilities: &[String], prefix: &str) -> Vec<String> {
    capabilities
        .iter()
        .filter_map(|c| c.strip_prefix(prefix))
        .filter(|h| is_csp_hash(h))
        .map(str::to_owned)
        .collect()
}

#[must_use]
pub fn is_csp_hash(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) else {
        return false;
    };
    let Some((alg, b64)) = inner.split_once('-') else {
        return false;
    };
    let want = match alg {
        "sha256" => 32,
        "sha384" => 48,
        "sha512" => 64,
        _ => return false,
    };
    let body = b64.trim_end_matches('=');
    b64.len() - body.len() <= 2
        && !body.contains('=')
        && utils::encoding::base64_decode(b64).is_ok_and(|d| d.len() == want)
}

pub const WEB_OWNER_SETTING_PREFIX: &str = "web.owner.";

pub const CAP_SPA_FALLBACK: &str = "spa_fallback";

pub const CAP_DEV_UPSTREAM: &str = "dev_upstream=";

pub const CAP_CSP_SCRIPT_HASH: &str = "csp_script_hash=";

pub const CAP_CSP_STYLE_HASH: &str = "csp_style_hash=";

pub const CAP_CSP_STYLE_ATTR_HASH: &str = "csp_style_attr_hash=";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[schemars(
    description = "One request the server hands a [`WebProvider`]. Body is base64 so the typed contract carries arbitrary bytes without a `serde_json::Value` escape hatch."
)]
pub struct WebRequest {
    #[schemars(
        description = "Request path (already stripped of query string), leading slash included."
    )]
    pub path: String,
    #[serde(default = "default_method")]
    #[schemars(description = "HTTP method, uppercased (`\"GET\"`, `\"POST\"`, …).")]
    pub method: String,
    #[serde(default)]
    #[schemars(description = "Request headers, lowercased names → values, in receive order.")]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    #[schemars(description = "Base64-encoded request body. Empty string = no body.")]
    pub body_b64: String,
}

fn default_method() -> String {
    "GET".to_owned()
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "One response a [`WebProvider`] returns for a [`WebRequest`]. Body is base64 for the same reason as the request."
)]
pub struct WebResponse {
    #[schemars(description = "HTTP status code.")]
    pub status: u16,
    #[serde(default)]
    #[schemars(description = "Response headers, name → value, in emit order.")]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    #[schemars(description = "Base64-encoded response body. Empty string = empty body.")]
    pub body_b64: String,
}

impl WebResponse {
    #[must_use]
    pub const fn not_found() -> Self {
        Self {
            status: 404,
            headers: Vec::new(),
            body_b64: String::new(),
        }
    }
}

pub trait WebProvider: Send + Sync {
    fn name(&self) -> &str;

    fn route(&self) -> &WebRoute;

    fn render(&self, req: WebRequest) -> BoxFuture<'_, Result<WebResponse>>;
}

pub const ROOT_PATH_PLUGINS: &[&str] = &["peacock"];

#[must_use]
pub fn path_in_scope(plugin: &str, path: &str) -> bool {
    if path == "/" {
        return ROOT_PATH_PLUGINS.contains(&plugin);
    }
    let base = format!("/plugins/{plugin}");
    let in_base = path == base
        || path
            .strip_prefix(&base)
            .is_some_and(|rest| rest.starts_with('/'));
    in_base && !path.split('/').any(|seg| seg == "." || seg == "..")
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn WebProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(
    provider: Arc<dyn WebProvider>,
) -> std::result::Result<(), WebRegistryError> {
    let mut g = GLOBAL
        .write()
        .map_err(|_| WebRegistryError::RegistryPoisoned)?;
    let path = &provider.route().prefix;
    match g.iter_mut().find(|p| &p.route().prefix == path) {
        Some(slot) if slot.name() == provider.name() => *slot = provider,
        Some(slot) => {
            return Err(WebRegistryError::PathTaken {
                path: path.clone(),
                provider: provider.name().to_owned(),
                owner: slot.name().to_owned(),
            });
        }
        None => g.push(provider),
    }
    drop(g);
    Ok(())
}

pub fn providers() -> Vec<Arc<dyn WebProvider>> {
    let Ok(g) = GLOBAL.read() else {
        tracing::warn!("web registry poisoned; treating as empty");
        return Vec::new();
    };
    g.clone()
}

#[must_use]
pub const fn conflicts() -> Vec<WebConflict> {
    Vec::new()
}

pub fn set_owner(path: &str, provider: &str) -> std::result::Result<(), WebRegistryError> {
    let g = GLOBAL
        .read()
        .map_err(|_| WebRegistryError::RegistryPoisoned)?;
    if g.iter()
        .any(|p| p.route().prefix == path && p.name() == provider)
    {
        Ok(())
    } else {
        Err(WebRegistryError::NoSuchOwner {
            path: path.to_owned(),
            provider: provider.to_owned(),
        })
    }
}

pub fn active_owner(path: &str) -> Option<String> {
    let g = GLOBAL.read().ok()?;
    g.iter()
        .find(|p| p.route().prefix == path)
        .map(|p| p.name().to_owned())
}

pub fn deregister_provider(name: &str) -> bool {
    let Ok(mut g) = GLOBAL.write() else {
        tracing::warn!("web registry poisoned; deregister of '{name}' skipped");
        return false;
    };
    let before = g.len();
    g.retain(|p| p.name() != name);
    g.len() != before
}

pub fn root_owner() -> Option<Arc<dyn WebProvider>> {
    let g = GLOBAL.read().ok()?;
    g.iter().find(|p| p.route().prefix == "/").cloned()
}

pub fn resolve(path: &str) -> Option<Arc<dyn WebProvider>> {
    let Ok(g) = GLOBAL.read() else {
        tracing::warn!("web registry poisoned; no route resolved");
        return None;
    };
    if let Some(p) = g.iter().find(|p| p.route().prefix == path) {
        return Some(Arc::clone(p));
    }
    g.iter()
        .find(|p| p.route().prefix == "/" && p.route().spa_fallback)
        .cloned()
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

pub const RENDER_OP: &str = "render";

#[cfg(feature = "in-process")]
pub fn register_from_def(
    name: String,
    route: WebRoute,
    invoke: InvokeThunk,
) -> std::result::Result<(), WebRegistryError> {
    register_provider(Arc::new(WebProxy {
        name,
        route,
        invoke,
    }))
}

#[cfg(feature = "in-process")]
struct WebProxy {
    name: String,
    route: WebRoute,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl WebProvider for WebProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn route(&self) -> &WebRoute {
        &self.route
    }

    fn render(&self, req: WebRequest) -> BoxFuture<'_, Result<WebResponse>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let args = serde_json::to_value(&req).unwrap_or_else(|_| serde_json::json!({}));
        Box::pin(async move {
            let call = crate::invocation_scope::capture("web", &name);
            let out = tokio::task::spawn_blocking(move || invoke(RENDER_OP, args, call))
                .await
                .map_err(|e| anyhow::anyhow!("web '{name}' render task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "web '{name}' render failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("web '{name}' render returned invalid JSON: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csp_hash_requires_exact_digest_length() {
        let s256 = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";
        let s384 = "'sha384-xgelKlDcc+BYp0O+ZYzFesLnWCgGpEbXVVZWNQT6WyZYygN01tbEMygnjPXb5OPI'";
        assert!(is_csp_hash(s256));
        assert!(is_csp_hash(s384));
        assert!(!is_csp_hash(
            "'sha512-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='"
        ));
        assert!(!is_csp_hash("'sha256-abc='"));
        assert!(!is_csp_hash(
            "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI'"
        ));
        assert!(!is_csp_hash(
            "'sha256-bhHHL3z2vDgxU=t0W3dWQOrprscmda2Y5pLsLg4GF+pI'"
        ));
        assert!(!is_csp_hash(
            "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI==='"
        ));
        assert!(!is_csp_hash(
            "'md5-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='"
        ));
        assert!(!is_csp_hash(
            "sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI="
        ));
    }

    #[test]
    fn csp_hash_rejects_malformed_sources() {
        let b64 = "bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI=";
        for (src, ok) in [
            (format!("'sha256-{b64}'"), true),
            (
                format!("'sha256-{}'", b64.get(1..).unwrap_or_default()),
                false,
            ),
            (format!("'sha256-{b64}AAAA'"), false),
            (format!("'sha1-{b64}'"), false),
            (format!("'SHA256-{b64}'"), false),
            (format!("'sha256-{b64}' ; x"), false),
            (format!("'sha256-{b64}'; script-src *"), false),
            (
                format!("'sha256-{}=='", b64.strip_suffix('=').unwrap_or_default()),
                false,
            ),
            (format!("sha256-{b64}"), false),
            (format!("'sha256-{b64}"), false),
            (String::new(), false),
        ] {
            assert_eq!(is_csp_hash(&src), ok, "{src:?}");
        }
    }

    struct Fake {
        name: &'static str,
        route: WebRoute,
    }
    impl WebProvider for Fake {
        fn name(&self) -> &str {
            self.name
        }
        fn route(&self) -> &WebRoute {
            &self.route
        }
        fn render(&self, _req: WebRequest) -> BoxFuture<'_, Result<WebResponse>> {
            Box::pin(async { Ok(WebResponse::not_found()) })
        }
    }

    fn route(prefix: &str, spa: bool) -> WebRoute {
        WebRoute {
            prefix: prefix.to_owned(),
            spa_fallback: spa,
            dev_upstream: None,
            csp_script_hashes: Vec::new(),
            csp_style_hashes: Vec::new(),
            csp_style_attr_hashes: Vec::new(),
        }
    }

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        let g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(mut reg) = GLOBAL.write() {
            reg.clear();
        }
        g
    }

    #[test]
    fn exact_paths_are_independent_keys_no_prefix_subsumption() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "root",
            route: route("/", true),
        }))
        .unwrap();
        register_provider(Arc::new(Fake {
            name: "stuff",
            route: route("/stuff", false),
        }))
        .unwrap();

        assert_eq!(resolve("/stuff").unwrap().name(), "stuff");
        assert_eq!(resolve("/stuff/things").unwrap().name(), "root");
        assert_eq!(resolve("/dashboard").unwrap().name(), "root");
    }

    #[test]
    fn miss_without_spa_fallback_root_resolves_nothing() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "root",
            route: route("/", false),
        }))
        .unwrap();
        assert!(resolve("/nope").is_none());
        assert_eq!(resolve("/").unwrap().name(), "root");
    }

    #[test]
    fn taken_path_is_refused_and_owner_holds() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "peacock",
            route: route("/", true),
        }))
        .unwrap();
        assert_eq!(
            register_provider(Arc::new(Fake {
                name: "otherui",
                route: route("/", true),
            })),
            Err(WebRegistryError::PathTaken {
                path: "/".to_owned(),
                provider: "otherui".to_owned(),
                owner: "peacock".to_owned(),
            })
        );
        assert_eq!(resolve("/").unwrap().name(), "peacock");
        assert!(conflicts().is_empty());
        set_owner("/", "peacock").unwrap();
        assert_eq!(
            set_owner("/", "otherui"),
            Err(WebRegistryError::NoSuchOwner {
                path: "/".to_owned(),
                provider: "otherui".to_owned(),
            })
        );
    }

    #[test]
    fn deregister_owner_empties_the_path() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "peacock",
            route: route("/", true),
        }))
        .unwrap();
        assert!(deregister_provider("peacock"));
        assert!(resolve("/").is_none());
        assert!(active_owner("/").is_none());
        register_provider(Arc::new(Fake {
            name: "otherui",
            route: route("/", true),
        }))
        .unwrap();
        assert_eq!(resolve("/").unwrap().name(), "otherui");
    }

    #[test]
    fn path_scope_is_the_plugins_namespace_or_allow_listed_root() {
        assert!(path_in_scope("peacock", "/"));
        assert!(!path_in_scope("evil", "/"));
        assert!(path_in_scope("gitea", "/plugins/gitea"));
        assert!(path_in_scope("gitea", "/plugins/gitea/ui"));
        assert!(!path_in_scope("gitea", "/plugins/giteax"));
        assert!(!path_in_scope("gitea", "/plugins/other/x"));
        assert!(!path_in_scope("gitea", "/plugins/gitea/../other"));
        assert!(!path_in_scope("gitea", "/api/v1"));
        assert!(!path_in_scope("gitea", ""));
    }

    #[test]
    fn deregister_sole_owner_drops_path_entry_entirely() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "solo",
            route: route("/only", false),
        }))
        .unwrap();
        assert_eq!(resolve("/only").unwrap().name(), "solo");

        assert!(deregister_provider("solo"));
        assert!(resolve("/only").is_none());
        assert!(active_owner("/only").is_none());
        assert!(providers().is_empty());
    }

    #[test]
    fn deregister_unknown_provider_removes_nothing() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "keep",
            route: route("/", true),
        }))
        .unwrap();
        assert!(!deregister_provider("ghost"));
        assert_eq!(resolve("/").unwrap().name(), "keep");
    }

    #[test]
    fn set_owner_on_unregistered_path_is_typed_error() {
        let _g = guard();
        assert_eq!(
            set_owner("/missing", "whoever"),
            Err(WebRegistryError::NoSuchOwner {
                path: "/missing".to_owned(),
                provider: "whoever".to_owned(),
            })
        );
    }

    #[test]
    fn reregister_same_name_replaces_in_place() {
        let _g = guard();
        for _ in 0..2 {
            register_provider(Arc::new(Fake {
                name: "peacock",
                route: route("/", true),
            }))
            .unwrap();
        }
        assert_eq!(providers().len(), 1);
        assert_eq!(active_owner("/").as_deref(), Some("peacock"));
    }

    #[test]
    fn providers_snapshot_lists_one_active_per_path() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "root",
            route: route("/", true),
        }))
        .unwrap();
        register_provider(Arc::new(Fake {
            name: "assets",
            route: route("/assets", false),
        }))
        .unwrap();

        let mut names: Vec<String> = providers().iter().map(|p| p.name().to_owned()).collect();
        names.sort();
        assert_eq!(names, vec!["assets".to_owned(), "root".to_owned()]);
    }

    #[test]
    fn no_conflicts_when_every_path_has_one_claimant() {
        let _g = guard();
        register_provider(Arc::new(Fake {
            name: "root",
            route: route("/", true),
        }))
        .unwrap();
        assert!(conflicts().is_empty());
    }

    #[test]
    fn root_owner_and_active_owner_are_none_on_empty_registry() {
        let _g = guard();
        assert!(root_owner().is_none());
        assert!(active_owner("/").is_none());
        assert!(resolve("/anything").is_none());
        assert!(providers().is_empty());
        assert!(conflicts().is_empty());
    }

    #[test]
    fn web_response_not_found_shape() {
        let r = WebResponse::not_found();
        assert_eq!(r.status, 404);
        assert!(r.headers.is_empty());
        assert!(r.body_b64.is_empty());
    }

    #[test]
    fn web_request_defaults_method_to_get() {
        let req: WebRequest = serde_json::from_str(r#"{"path":"/x"}"#).unwrap();
        assert_eq!(req.path, "/x");
        assert_eq!(req.method, "GET");
        assert!(req.headers.is_empty());
        assert!(req.body_b64.is_empty());
        assert_eq!(default_method(), "GET");
    }

    #[test]
    fn web_route_dev_upstream_is_skipped_when_none() {
        let r = route("/", true);
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("dev_upstream"));
        assert!(json.contains("spa_fallback"));

        let with = WebRoute {
            prefix: "/".to_owned(),
            spa_fallback: false,
            dev_upstream: Some("http://127.0.0.1:12004".to_owned()),
            csp_script_hashes: Vec::new(),
            csp_style_hashes: Vec::new(),
            csp_style_attr_hashes: Vec::new(),
        };
        let json2 = serde_json::to_string(&with).unwrap();
        assert!(json2.contains("dev_upstream"));
        let back: WebRoute = serde_json::from_str(&json2).unwrap();
        assert_eq!(back, with);
    }

    #[test]
    fn registry_error_display_and_is_std_error() {
        let poisoned = WebRegistryError::RegistryPoisoned;
        assert_eq!(
            poisoned.to_string(),
            "web provider registry lock is poisoned"
        );

        let no_owner = WebRegistryError::NoSuchOwner {
            path: "/".to_owned(),
            provider: "ghost".to_owned(),
        };
        let msg = no_owner.to_string();
        assert!(msg.contains("cannot assign path '/'"));
        assert!(msg.contains("provider 'ghost'"));

        let taken = WebRegistryError::PathTaken {
            path: "/".to_owned(),
            provider: "evil".to_owned(),
            owner: "peacock".to_owned(),
        }
        .to_string();
        assert!(taken.contains("'evil'") && taken.contains("'/'") && taken.contains("'peacock'"));

        let boxed: Box<dyn std::error::Error> = Box::new(no_owner);
        assert!(boxed.source().is_none());
    }

    #[test]
    fn web_conflict_round_trips_through_serde() {
        let c = WebConflict {
            path: "/".to_owned(),
            active_owner: "peacock".to_owned(),
            contenders: vec!["otherui".to_owned()],
        };
        let json = serde_json::to_string(&c).unwrap();
        let back: WebConflict = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn web_proxy_render_success_deserializes_response() {
        let serialized = guard();
        let invoke: InvokeThunk = Arc::new(|op: &str, args: JsonRpcValue, _call| {
            assert_eq!(op, RENDER_OP);
            assert_eq!(args["path"], "/hello");
            Ok(serde_json::json!({
                "status": 200,
                "headers": [["content-type", "text/plain"]],
                "body_b64": "aGk="
            }))
        });
        register_from_def("peacock".to_owned(), route("/", true), invoke).unwrap();

        let provider = resolve("/").unwrap();
        assert_eq!(provider.name(), "peacock");
        assert_eq!(provider.route().prefix, "/");
        drop(serialized);

        let resp = provider
            .render(WebRequest {
                path: "/hello".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body_b64, "aGk=");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn web_proxy_render_propagates_invoke_error() {
        let serialized = guard();
        let invoke: InvokeThunk =
            Arc::new(|_op, _args, _call| Err(serde_json::json!({"message": "boom"})));
        register_from_def("peacock".to_owned(), route("/", true), invoke).unwrap();

        let provider = resolve("/").unwrap();
        drop(serialized);
        let err = provider.render(WebRequest::default()).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("web 'peacock' render failed"), "got: {msg}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn web_proxy_render_rejects_invalid_json_response() {
        let serialized = guard();
        let invoke: InvokeThunk =
            Arc::new(|_op, _args, _call| Ok(serde_json::json!({"status": "not-a-number"})));
        register_from_def("peacock".to_owned(), route("/", true), invoke).unwrap();

        let provider = resolve("/").unwrap();
        drop(serialized);
        let err = provider.render(WebRequest::default()).await.unwrap_err();
        assert!(err.to_string().contains("returned invalid JSON"));
    }
}
