//! Ordered endpoint reachability paths.
//!
//! An addressable thing (a plugin endpoint, a mesh peer, a mounted share) is
//! reachable by several independent paths — a LAN `IP`, an IPv6 address, a
//! Tailscale address, an FQDN via a reverse proxy, or a local unix socket.
//! There is **no scalar `baseUrl`/`host`/`url`/`socketPath` anywhere**: every
//! addressable thing carries ONE ordered `routes: Vec<Route>`, index 0 = the
//! primary/base, the rest alternates in priority order. A consumer tries each
//! enabled [`Route`] in order until one answers.
//!
//! This is the single shared type across the whole system — the mesh
//! (`contract::ClaimAddress`, `db::MeshPeerAddress`, `system::mesh::PeerAddressDto`)
//! and every plugin endpoint (`#[endpoint_resource]`'s built-in `routes`
//! column) all use `Route`, not just a shared field name. `utils` is the
//! dependency-free leaf so this one type can be shared without a dependency
//! cycle.
//!
//! A `Route` is a reachability path, NOT an IP routing-table entry or an HTTP
//! route — the mandatory [`Route::kind`] tag (`lan_v4`, `tailscale_v4`, `unix`,
//! …) disambiguates.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One reachable path to an addressable thing.\n\nThe URL is reconstructed at resolve time as `scheme://value[:port]` — the pieces are stored separately so there is no scalar URL to drift, and so a per-plugin scheme (a websocket `ws://`, a unix socket) is data, not hardcoded logic."
)]
pub struct Route {
    #[schemars(
        description = "Network-path label driving priority + operator intent: `lan_v4` | `lan_v6` | `tailscale_v4` | `tailscale_v6` | `fqdn` | `unix`."
    )]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Transport scheme: `http` | `https` | `ws` | `wss` | `unix` | … . `None` for mesh peers (dialed by `value:port`, no URL scheme)."
    )]
    pub scheme: Option<String>,
    #[schemars(
        description = "The BARE host / IP (or filesystem path when `kind`/`scheme` = `unix`). Never a full URL — no scheme, no port."
    )]
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Port, when applicable. `None` for schemeless mesh entries that carry the port elsewhere, or for unix sockets."
    )]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Export / share path on the server, for a route that addresses a mount source rather than an HTTP endpoint. An NFS `host:/export` source folds to `value = host`, `path = \"/export\"`; an SMB `//server/share` to `value = server`, `path = \"/share\"`. `None` for endpoint/mesh routes, which have no export path."
    )]
    pub path: Option<String>,
    #[serde(default = "default_true")]
    #[schemars(description = "When `false`, resolvers skip this entry without probing.")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Desired-state intent: when `true`, orca should *realize* this route in the world via the route-realization capability — fanning it out to every registered realizer that handles its kind (an `fqdn` to Caddy + AdGuard + Tailscale DNS; an ip/address to an OPNsense static route). A descriptive route (a learned peer/topology address) leaves this `false` and is never registered; only a route a consumer explicitly asks to register sets it."
    )]
    pub register: bool,

    // ── mesh-only, defaulted so plugin endpoints ignore them ──────────────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "How this route was learned (`mdns`, `proxmox`, `autodetect`, …).")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Human display label for the path, when the mesh has one.")]
    pub kind_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Epoch-millis this route was last observed reachable, when tracked.")]
    pub last_seen_at: Option<i64>,
}

const fn default_true() -> bool {
    true
}

impl Route {
    /// An enabled plugin-endpoint route: `scheme://value:port`.
    pub fn new(
        kind: impl Into<String>,
        scheme: impl Into<String>,
        value: impl Into<String>,
        port: Option<u16>,
    ) -> Self {
        Self {
            kind: kind.into(),
            scheme: Some(scheme.into()),
            value: value.into(),
            port,
            path: None,
            enabled: true,
            register: false,
            source: None,
            kind_label: None,
            last_seen_at: None,
        }
    }

    /// A *learned* schemeless mesh route: dialed by `value`, tagged with where
    /// it was learned (`source`) and when it was last observed reachable
    /// (`last_seen_at`, epoch seconds). The one constructor for turning an
    /// addressing DB row (`mesh_peer_addresses`, `host_addressing`) into a
    /// [`Route`] — callers never hand-assemble the `source`/`last_seen_at`
    /// `Option` wrapping. `kind_label` is left unset; it is a presentation
    /// concern stamped at the edge (the mesh label vocabulary lives in `system`).
    pub fn learned(
        kind: impl Into<String>,
        value: impl Into<String>,
        source: impl Into<String>,
        last_seen_at: i64,
    ) -> Self {
        Self {
            source: Some(source.into()),
            last_seen_at: Some(last_seen_at),
            ..Self::mesh(kind, value, None)
        }
    }

    /// A schemeless mesh route: dialed by `value` (+ optional `port`), no URL.
    pub fn mesh(kind: impl Into<String>, value: impl Into<String>, port: Option<u16>) -> Self {
        Self {
            kind: kind.into(),
            scheme: None,
            value: value.into(),
            port,
            path: None,
            enabled: true,
            register: false,
            source: None,
            kind_label: None,
            last_seen_at: None,
        }
    }

    /// Reconstruct the base URL `scheme://value[:port]`, or `None` when this
    /// route has no scheme (a schemeless mesh entry that is not URL-addressable).
    /// An IPv6 literal `value` is bracketed. No trailing slash, no path — the
    /// caller appends any plugin-specific suffix.
    #[must_use]
    pub fn base_url(&self) -> Option<String> {
        let scheme = self.scheme.as_ref()?;
        let host = if self.value.contains(':') && !self.value.starts_with('[') {
            // Bare IPv6 literal → bracket it for URL authority form.
            format!("[{}]", self.value)
        } else {
            self.value.clone()
        };
        Some(self.port.map_or_else(
            || format!("{scheme}://{host}"),
            |p| format!("{scheme}://{host}:{p}"),
        ))
    }

    #[must_use]
    pub fn route_kind(&self) -> Option<RouteKind> {
        RouteKind::parse(&self.kind)
    }

    #[must_use]
    pub fn url(&self) -> Option<String> {
        self.base_url()
            .map(|base| format!("{base}{}", self.path.as_deref().unwrap_or("")))
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Where a route can be reached from.")]
pub enum RouteReach {
    Lan,
    Tailnet,
    Remote,
    Local,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "The kind of a route, in the order a person should try them.")]
pub enum RouteKind {
    Fqdn,
    PublicFqdn,
    TailscaleFqdn,
    LanV4,
    LanV6,
    TailscaleV4,
    TailscaleV6,
    Unix,
}

impl RouteKind {
    pub const ALL: [Self; 8] = [
        Self::Fqdn,
        Self::PublicFqdn,
        Self::TailscaleFqdn,
        Self::LanV4,
        Self::LanV6,
        Self::TailscaleV4,
        Self::TailscaleV6,
        Self::Unix,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fqdn => "fqdn",
            Self::PublicFqdn => "public_fqdn",
            Self::TailscaleFqdn => "tailscale_fqdn",
            Self::LanV4 => "lan_v4",
            Self::LanV6 => "lan_v6",
            Self::TailscaleV4 => "tailscale_v4",
            Self::TailscaleV6 => "tailscale_v6",
            Self::Unix => "unix",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fqdn => "FQDN",
            Self::PublicFqdn => "Public FQDN",
            Self::TailscaleFqdn => "Tailscale FQDN",
            Self::LanV4 => "LAN IPv4",
            Self::LanV6 => "LAN IPv6",
            Self::TailscaleV4 => "Tailscale IPv4",
            Self::TailscaleV6 => "Tailscale IPv6",
            Self::Unix => "Unix socket",
        }
    }

    #[must_use]
    pub const fn reach(self) -> RouteReach {
        match self {
            Self::Fqdn | Self::LanV4 | Self::LanV6 => RouteReach::Lan,
            Self::TailscaleFqdn | Self::TailscaleV4 | Self::TailscaleV6 => RouteReach::Tailnet,
            Self::PublicFqdn => RouteReach::Remote,
            Self::Unix => RouteReach::Local,
        }
    }

    #[must_use]
    pub const fn is_name(self) -> bool {
        matches!(self, Self::Fqdn | Self::PublicFqdn | Self::TailscaleFqdn)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(transparent)]
#[schemars(
    description = "An ordered, priority-ranked set of reachability [`Route`]s for one addressable thing.\n\nThis is the first-class collection the \"no scalar URL — one ordered `routes[]`\" rule is built on: index 0 is the primary/base, the rest are alternates in descending priority, and a consumer walks them in order until one answers. The ordering-is-priority invariant, dedup, and the primary / enabled accessors live HERE (as methods) instead of being re-implemented at every call site over a bare `Vec<Route>`.\n\n`#[serde(transparent)]` so it is wire- and column-identical to the `Vec<Route>` it replaces (a bare JSON array) — no migration of stored rows. Deref to `[Route]` gives every slice method (`iter`, `first`, `is_empty`, `len`, `contains`) for free, and deref coercion lets a `&Routes` pass wherever a `&[Route]` is expected (e.g. the plugin-toolkit resolver)."
)]
pub struct Routes(Vec<Route>);

impl Routes {
    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Append `route` unless an equal-identity path (same `kind` + `value`,
    /// matching the `mesh_peer_addresses` PK and the inventory union semantics)
    /// is already present. Preserves priority order — the first occurrence
    /// wins, so a higher-priority earlier entry is never displaced by a later
    /// duplicate.
    pub fn push(&mut self, route: Route) {
        if !self
            .0
            .iter()
            .any(|r| r.kind == route.kind && r.value == route.value)
        {
            self.0.push(route);
        }
    }

    /// Number of routes in the set (enabled or not).
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// True when the set holds no routes. Named inherently (not only via the
    /// `Deref` slice method) so it is reachable as a `Routes::is_empty` path in
    /// `#[serde(skip_serializing_if = "Routes::is_empty")]`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The primary reachable path: the first enabled route. `None` when the set
    /// is empty or every route is disabled.
    #[must_use]
    pub fn primary(&self) -> Option<&Route> {
        self.0.iter().find(|r| r.enabled)
    }

    /// The enabled routes in priority order — the sequence a resolver probes.
    pub fn enabled(&self) -> impl Iterator<Item = &Route> {
        self.0.iter().filter(|r| r.enabled)
    }

    /// The highest-priority route of a given `kind` (`"lan_v4"`, `"fqdn"`, …).
    #[must_use]
    pub fn find_kind(&self, kind: &str) -> Option<&Route> {
        self.0.iter().find(|r| r.kind == kind)
    }

    /// Consume into the underlying `Vec<Route>`.
    /// The primary reachable URL (`scheme://value[:port]`) — the first enabled,
    /// URL-addressable route. Empty when nothing here is URL-addressable.
    ///
    /// This is the single-URL convenience for a caller that probes one path; a
    /// caller that wants failover walks [`Routes::enabled`] in priority order
    /// itself. There is no scalar `base_url` anywhere — reachability IS the
    /// ordered set, and this only reconstructs a URL from it.
    #[must_use]
    pub fn primary_url(&self) -> String {
        self.enabled().find_map(Route::base_url).unwrap_or_default()
    }

    /// The host port a workload should publish on. Taken from the dedicated
    /// `lan_v4` route — the LOCAL bind, distinct from the reach paths
    /// (fqdn/tailscale/wireguard) — falling back to `default`, the software's
    /// own in-container port, when no `lan_v4` route pins one.
    ///
    /// This is what lets N instances of one provider coexist on a host: each
    /// binds its own port.
    #[must_use]
    pub fn publish_port(&self, default: u16) -> u16 {
        self.find_kind("lan_v4")
            .and_then(|r| r.port)
            .unwrap_or(default)
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<Route> {
        self.0
    }
}

impl std::ops::Deref for Routes {
    type Target = [Route];
    fn deref(&self) -> &[Route] {
        &self.0
    }
}

impl From<Vec<Route>> for Routes {
    /// Adopt an existing vec as-is (order preserved; NOT de-duplicated — the
    /// caller asserted the order). Use [`Routes::push`] to dedup on insert.
    fn from(v: Vec<Route>) -> Self {
        Self(v)
    }
}

impl FromIterator<Route> for Routes {
    /// Collect with dedup-on-insert via [`Routes::push`], preserving priority.
    fn from_iter<I: IntoIterator<Item = Route>>(iter: I) -> Self {
        let mut routes = Self::new();
        for r in iter {
            routes.push(r);
        }
        routes
    }
}

impl IntoIterator for Routes {
    type Item = Route;
    type IntoIter = std::vec::IntoIter<Route>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Routes {
    type Item = &'a Route;
    type IntoIter = std::slice::Iter<'a, Route>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Budget for the probe request itself; the shared client's first build is
/// awaited beforehand so a slow build (macOS proxy read) never counts against it.
#[cfg(feature = "http")]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(feature = "http")]
pub async fn probe_http(url: &str, insecure: bool) -> bool {
    probe_with(crate::http::shared(), url, insecure).await
}

#[cfg(feature = "http")]
async fn probe_with(client: &crate::http::Client, url: &str, insecure: bool) -> bool {
    if client.ready(insecure).await.is_err() {
        return false;
    }
    match client
        .get(url)
        .insecure(insecure)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
    {
        Ok(_) | Err(crate::http::HttpError::Status { .. }) => true,
        Err(_) => false,
    }
}

fn last_good() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub async fn resolve_reachable<F, Fut>(
    key: &str,
    routes: &[Route],
    probe: F,
) -> anyhow::Result<String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = bool>,
{
    let candidates: Vec<(String, &Route)> = routes
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| r.base_url().map(|u| (u, r)))
        .collect();
    if candidates.is_empty() {
        anyhow::bail!(
            "endpoint '{key}' has no enabled URL-addressable routes; register one with `--route kind=scheme://value[:port]`"
        );
    }
    // One route leaves nothing to choose; the request's own error is the answer.
    if let [(url, _)] = candidates.as_slice() {
        return Ok(url.clone());
    }

    let cached = last_good().lock().ok().and_then(|m| m.get(key).cloned());
    let mut order: Vec<&(String, &Route)> = Vec::with_capacity(candidates.len());
    if let Some(url) = &cached
        && let Some(hit) = candidates.iter().find(|(u, _)| u == url)
    {
        order.push(hit);
    }
    for c in &candidates {
        if !order.iter().any(|(u, _)| *u == c.0) {
            order.push(c);
        }
    }

    let mut tried: Vec<String> = Vec::new();
    for (url, route) in order {
        if probe(url.clone()).await {
            if let Ok(mut m) = last_good().lock() {
                m.insert(key.to_owned(), url.clone());
            }
            return Ok(url.clone());
        }
        tried.push(format!("{}={}", route.kind, url));
    }
    anyhow::bail!(
        "endpoint '{key}' unreachable on all {} registered path(s): {}",
        tried.len(),
        tried.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_with_port() {
        let r = Route::new("lan_v4", "http", "10.0.0.15", Some(8989));
        assert_eq!(r.base_url().as_deref(), Some("http://10.0.0.15:8989"));
    }

    #[test]
    fn base_url_no_port() {
        let r = Route::new("fqdn", "https", "sonarr.example.com", None);
        assert_eq!(r.base_url().as_deref(), Some("https://sonarr.example.com"));
    }

    #[test]
    fn base_url_ipv6_bracketed() {
        let r = Route::new("lan_v6", "http", "fd00::1", Some(80));
        assert_eq!(r.base_url().as_deref(), Some("http://[fd00::1]:80"));
    }

    #[test]
    fn schemeless_mesh_route_has_no_base_url() {
        let r = Route::mesh("lan_v4", "10.0.0.15", Some(7777));
        assert_eq!(r.base_url(), None);
    }

    #[test]
    fn serde_omits_none_and_defaults_enabled() {
        let json =
            serde_json::to_string(&Route::new("lan_v4", "http", "10.0.0.15", Some(80))).unwrap();
        // No null scheme/port noise; camelCase; enabled present.
        assert!(json.contains("\"kind\":\"lan_v4\""));
        assert!(json.contains("\"value\":\"10.0.0.15\""));
        assert!(!json.contains("lastSeenAt"));
        // Round-trips.
        let back: Route = serde_json::from_str(&json).unwrap();
        assert!(back.enabled);
    }

    #[test]
    fn routes_push_dedups_by_kind_and_value_preserving_priority() {
        let mut routes = Routes::new();
        routes.push(Route::new("lan_v4", "http", "10.0.0.5", Some(80)));
        // Same (kind, value) — dropped even though port differs (first wins).
        routes.push(Route::new("lan_v4", "https", "10.0.0.5", Some(443)));
        routes.push(Route::new("fqdn", "https", "x.example.com", None));
        assert_eq!(routes.len(), 2);
        assert_eq!(routes.primary().unwrap().scheme.as_deref(), Some("http"));
        assert_eq!(routes.find_kind("fqdn").unwrap().value, "x.example.com");
    }

    #[test]
    fn routes_primary_skips_disabled() {
        let routes = Routes::from(vec![
            Route {
                enabled: false,
                ..Route::new("lan_v4", "http", "10.0.0.5", Some(80))
            },
            Route::new("fqdn", "https", "x.example.com", None),
        ]);
        assert_eq!(routes.primary().unwrap().kind, "fqdn");
        assert_eq!(routes.enabled().count(), 1);
    }

    #[test]
    fn routes_serde_transparent_is_a_bare_array() {
        let routes = Routes::from(vec![Route::mesh("lan_v4", "10.0.0.5", None)]);
        let json = serde_json::to_string(&routes).unwrap();
        assert!(json.starts_with('['), "expected bare array, got {json}");
        let back: Routes = serde_json::from_str(&json).unwrap();
        assert_eq!(back, routes);
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut f = std::pin::pin!(f);
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn resolve_no_enabled_routes_errors() {
        let routes = vec![Route {
            enabled: false,
            ..Route::new("lan_v4", "http", "127.0.0.1", Some(1))
        }];
        assert!(block_on(resolve_reachable("none", &routes, |_| async { true })).is_err());
    }

    #[test]
    fn resolve_first_reachable_wins_and_is_cached() {
        let routes = vec![
            Route::new("lan_v4", "http", "10.0.0.1", Some(1)),
            Route::new("fqdn", "https", "x.example.com", None),
        ];
        let url = block_on(resolve_reachable("cache", &routes, |u| async move {
            u.starts_with("https")
        }))
        .unwrap();
        assert_eq!(url, "https://x.example.com");
        let probed = std::cell::RefCell::new(Vec::new());
        block_on(resolve_reachable("cache", &routes, |u| {
            probed.borrow_mut().push(u);
            async { true }
        }))
        .unwrap();
        assert_eq!(probed.borrow()[0], "https://x.example.com");
    }

    #[test]
    fn resolve_all_down_lists_tried_paths() {
        let routes = vec![
            Route::new("lan_v4", "http", "10.0.0.1", Some(1)),
            Route::new("fqdn", "https", "x.example.com", None),
        ];
        let err = block_on(resolve_reachable("down", &routes, |_| async { false }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("lan_v4=http://10.0.0.1:1"), "got: {err}");
        assert!(err.contains("fqdn=https://x.example.com"), "got: {err}");
    }

    #[test]
    fn resolve_single_route_skips_the_probe() {
        let routes = vec![Route::new("lan_v4", "http", "10.0.0.1", Some(1))];
        let url = block_on(resolve_reachable("single", &routes, |_| async {
            panic!("a single route must not be probed")
        }))
        .unwrap();
        assert_eq!(url, "http://10.0.0.1:1");
    }

    #[cfg(feature = "http")]
    #[tokio::test(start_paused = true)]
    async fn probe_budget_excludes_a_slow_client_build() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let (client, gate, done) = crate::http::gated_client(Some(PROBE_TIMEOUT * 10));
        let url = server.uri();
        let mut probe = std::pin::pin!(probe_with(&client, &url, false));
        let poll = |cx: &mut std::task::Context<'_>| {
            std::task::Poll::Ready(probe.as_mut().poll(cx).is_pending())
        };
        let mut poll = poll;
        assert!(std::future::poll_fn(&mut poll).await, "build is gated");
        tokio::time::advance(PROBE_TIMEOUT * 2).await;
        assert!(
            std::future::poll_fn(&mut poll).await,
            "a build outlasting the probe budget is still awaited"
        );
        gate.send(()).unwrap();
        done.notified().await;
        tokio::time::resume();
        assert!(probe.await);
    }
}
