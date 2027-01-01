use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, StatusCode};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};
use tower::ServiceExt;
use utils::sync::LockExt;

fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).locked()
}

pub(crate) struct IsolatedEnv {
    _guard: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    pub home: PathBuf,
    pub db_path: PathBuf,
}

impl IsolatedEnv {
    pub(crate) fn router(&self) -> anyhow::Result<Router> {
        dispatch::init()?;
        self.scoped_router(true)
    }

    pub(crate) fn write<R>(
        &self,
        f: impl FnOnce(&db::Conn) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        db::with_thread_db_path(&self.db_path, || db::pool::Db::process().write(f))
    }

    pub(crate) fn config(&self) -> std::sync::Arc<contract::config::Config> {
        std::sync::Arc::new(
            contract::config::Config::under(&self.home).with_db_path(self.db_path.clone()),
        )
    }

    pub(crate) fn specs_dir(&self) -> PathBuf {
        self.home.join("specs")
    }

    pub(crate) fn scoped_router(&self, dev: bool) -> anyhow::Result<Router> {
        db::consistent::testing::solo();
        let db_path = self.db_path.clone();
        let router = db::with_thread_db_path(&self.db_path, || {
            orca_server::serve::build_router_with(
                dev,
                &self.db_path,
                self.config(),
                &self.specs_dir(),
            )
        })?;
        Ok(router.layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                db::with_db_path(db_path.clone(), next.run(req))
            },
        )))
    }
}

pub(crate) fn with_isolated_env() -> anyhow::Result<IsolatedEnv> {
    let guard = env_lock();
    auth::testing::member_pki()?;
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

pub(crate) fn mint_token(env: &IsolatedEnv, role: &str) -> anyhow::Result<String> {
    mint_token_with(env, role, false)
}

pub(crate) fn mint_token_with(
    env: &IsolatedEnv,
    role: &str,
    can_mutate: bool,
) -> anyhow::Result<String> {
    mint_token_for(env, role, "admin", can_mutate)
}

pub(crate) fn mint_super_admin_token(env: &IsolatedEnv) -> anyhow::Result<String> {
    mint_token_for(env, "super-admin", "super-admin", false)
}

fn mint_token_for(
    env: &IsolatedEnv,
    role: &str,
    user_role: &str,
    can_mutate: bool,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        env.db_path.parent().is_some_and(std::path::Path::exists),
        "isolated env tempdir must exist before minting a token"
    );
    let mut raw = [0u8; 16];
    let unique = utils::id::new();
    let seed = unique.as_bytes();
    for (i, b) in raw.iter_mut().enumerate() {
        *b = seed.get(i).copied().unwrap_or(0);
    }
    let plaintext = format!("orca_{}", hex_lower(&raw));
    let hash = utils::hash::sha256_hex(plaintext.as_bytes());
    let id = utils::id::new();
    let now = utils::time::now_rfc3339();
    let user_id = utils::id::new();
    env.write(|conn| {
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: &user_id,
                username: &format!("tok-{user_id}"),
                password_hash: "x-hash",
                role: user_role,
                now: &now,
            },
        )?;
        auth::api_tokens::insert(
            conn,
            &auth::api_tokens::NewApiToken {
                id: &id,
                name: &format!("integration-{id}"),
                token_hash: &hash,
                role,
                created_at: &now,
                expires_at: None,
                user_id: Some(&user_id),
                can_mutate,
            },
        )
    })?;
    Ok(plaintext)
}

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
        builder = builder.header(
            axum::http::header::CONTENT_TYPE,
            utils::mime::ContentType::Json.as_str(),
        );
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
