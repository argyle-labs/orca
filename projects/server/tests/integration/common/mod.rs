use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, StatusCode};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};
use tower::ServiceExt;

fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// An isolated environment: holds the env lock and a fresh tempdir for the
/// whole test. Drop releases the lock (and removes the tempdir).
pub(crate) struct IsolatedEnv {
    _guard: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    pub home: PathBuf,
    pub db_path: PathBuf,
}

impl IsolatedEnv {
    pub(crate) fn router(&self) -> anyhow::Result<Router> {
        dispatch::init()?;
        Ok(self.scoped_router(true))
    }

    pub(crate) fn config(&self) -> std::sync::Arc<contract::config::Config> {
        std::sync::Arc::new(
            contract::config::Config::under(&self.home).with_db_path(self.db_path.clone()),
        )
    }

    pub(crate) fn specs_dir(&self) -> PathBuf {
        self.home.join("specs")
    }

    pub(crate) fn scoped_router(&self, dev: bool) -> Router {
        let db_path = self.db_path.clone();
        let router = db::with_thread_db_path(&self.db_path, || {
            orca::serve::build_router_with(dev, &self.db_path, self.config(), &self.specs_dir())
        });
        router.layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                db::with_db_path(db_path.clone(), next.run(req))
            },
        ))
    }
}

pub(crate) fn with_isolated_env() -> anyhow::Result<IsolatedEnv> {
    let guard = env_lock();
    let dir = tempfile::tempdir()?;
    let home = dir.path().to_path_buf();
    let db_path = home.join("orca.db");
    Ok(IsolatedEnv {
        _guard: guard,
        _dir: dir,
        home,
        db_path,
    })
}

/// Mint a real bearer token of the given role directly in the isolated DB and
/// return its plaintext. The stored row is `sha256(plaintext)` exactly as the
/// `auth.token.create` tool would write — so the bearer auth path
/// (`try_token_auth` → `find_by_hash`) is genuinely exercised.
pub(crate) fn mint_token(env: &IsolatedEnv, role: &str) -> anyhow::Result<String> {
    mint_token_with(env, role, false)
}

/// [`mint_token`] with the `can_mutate` opt-in set as given.
pub(crate) fn mint_token_with(
    env: &IsolatedEnv,
    role: &str,
    can_mutate: bool,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        env.db_path.parent().is_some_and(std::path::Path::exists),
        "isolated env tempdir must exist before minting a token"
    );
    let conn = db::with_thread_db_path(&env.db_path, db::open_default)?;
    let mut raw = [0u8; 16];
    // Deterministic-enough uniqueness without pulling `rand`: derive from a
    // fresh uuid so parallel mints never collide.
    let unique = utils::id::new();
    let seed = unique.as_bytes();
    for (i, b) in raw.iter_mut().enumerate() {
        *b = seed.get(i).copied().unwrap_or(0);
    }
    let plaintext = format!("orca_{}", hex_lower(&raw));
    let hash = utils::hash::sha256_hex(plaintext.as_bytes());
    let id = utils::id::new();
    let now = utils::time::now_rfc3339();
    // An unbound token is refused every role-gated tool, so bind it to a user
    // whose role does not cap the token's.
    let user_id = utils::id::new();
    identities::users::insert(
        &conn,
        &identities::users::NewUser {
            id: &user_id,
            username: &format!("tok-{user_id}"),
            password_hash: "x-hash",
            role: "admin",
            now: &now,
        },
    )?;
    auth::api_tokens::insert(
        &conn,
        &auth::api_tokens::NewApiToken {
            id: &id,
            name: "integration",
            token_hash: &hash,
            role,
            created_at: &now,
            expires_at: None,
            user_id: Some(&user_id),
            can_mutate,
        },
    )?;
    Ok(plaintext)
}

/// Admin-role token convenience wrapper.
pub(crate) fn mint_admin_token(env: &IsolatedEnv) -> anyhow::Result<String> {
    mint_token(env, "admin")
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .concat()
}

pub(crate) struct RawRequest<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub bearer: Option<&'a str>,
    pub json_body: Option<Vec<u8>>,
    pub headers: &'a [(&'a str, HeaderValue)],
}

pub(crate) async fn oneshot_with_headers(
    router: Router,
    request: RawRequest<'_>,
) -> anyhow::Result<(StatusCode, Vec<u8>)> {
    let peer = SocketAddr::from(([127, 0, 0, 1], 9999));
    let mut builder = Request::builder().method(request.method).uri(request.path);
    if let Some(tok) = request.bearer {
        builder = builder.header(axum::http::header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    for (name, value) in request.headers {
        builder = builder.header(*name, value.clone());
    }
    if request.json_body.is_some() {
        builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
    }
    let mut req = builder.body(request.json_body.map_or_else(Body::empty, Body::from))?;
    req.extensions_mut().insert(ConnectInfo(peer));

    let resp = router.oneshot(req).await?;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await?
        .to_vec();
    Ok((status, bytes))
}
