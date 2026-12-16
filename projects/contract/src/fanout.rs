//! Ask every system in the mesh the same question, concurrently.
//!
//! The addressing rule orca is built on: **a caller names a resource, never a
//! host.** Every machine exposes the same API, ids are the handle, and the
//! mesh dispatches. `peer` is transport plumbing underneath — it must never
//! surface as something an operator types.
//!
//! A domain that reads only its local registry quietly breaks that rule: the
//! surface is then one host's, and seeing the rest of the fleet means naming
//! a host, which is exactly what #647 removes. `containers` grew this fan-out
//! first; `backup` needs the same shape, so it lives here rather than being
//! copied — one implementation, so two domains cannot disagree about what a
//! system reported or about what an unreachable one means.
//!
//! Two invariants, both about not lying:
//!
//! - **The local system is answered in process, never dialed.** It has no
//!   roster row of its own; a host calling itself over the mesh is a bug.
//! - **An unreachable system is reported, never silently dropped.** It lands
//!   in `system_errors`, because "the fleet has none of these" means something
//!   different when part of the fleet was never asked.

use crate::ToolCtx;
use std::sync::Arc;

pub async fn remote_systems(
    ctx: &ToolCtx,
    system_errors: &mut Vec<String>,
) -> Vec<(String, String)> {
    let Ok(svc) = ctx.service::<Arc<dyn crate::RemoteExec>>() else {
        return Vec::new();
    };
    match svc.peers().await {
        Ok(peers) => peers
            .into_iter()
            .filter(|p| !p.is_local)
            .map(|p| (p.id, p.name))
            .collect(),
        Err(e) => {
            system_errors.push(format!("mesh roster unavailable: {e:#}"));
            Vec::new()
        }
    }
}

/// Dispatch one tool to one system and decode its typed output.
///
/// Every fan-out needs the same four steps — resolve the transport, encode the
/// args, name the tool from its `OrcaToolDef`, decode the reply — and each
/// domain had been writing them out again. `containers::exec_list_at` and the
/// backup providers call were the same function with different types.
///
/// Forwarding the caller's identity and correlation id is not optional: the
/// recipient re-applies role checks against the ORIGINAL caller, and a hop
/// that dropped the correlation id would break tracing one action across the
/// hosts it touched.
pub async fn exec_at<D>(peer: &str, args: &D::Args, ctx: &ToolCtx) -> anyhow::Result<D::Output>
where
    D: crate::OrcaToolDef,
    D::Args: serde::Serialize,
    D::Output: serde::de::DeserializeOwned,
{
    if ctx.relay_stops_here() {
        return Err(crate::mesh_relay::RelayedFanOut.into());
    }
    let svc = ctx.service::<Arc<dyn crate::RemoteExec>>()?;
    #[allow(clippy::disallowed_types)]
    let payload = serde_json::to_value(args)?;
    let outgoing = ctx.outgoing();
    let value = svc
        .exec(
            peer,
            D::NAME,
            payload,
            outgoing.caller,
            outgoing.correlation_id,
        )
        .await?;
    #[allow(clippy::disallowed_types)]
    Ok(serde_json::from_value(value)?)
}

/// What a fan-out gathered: the merged rows, and the systems that could not
/// be asked.
#[derive(Debug, Default)]
pub struct Gathered<T> {
    pub rows: Vec<T>,
    /// One entry per system that failed, prefixed with its display name so an
    /// operator can tell WHICH host is missing from the answer. Sorted, so the
    /// output is stable between calls.
    pub system_errors: Vec<String>,
}

/// Run `call` against every REMOTE system concurrently and merge the results.
///
/// The caller supplies the local rows — the local system is never dialed, and
/// answering it in process is what keeps a purely-local read costing no mesh
/// traffic at all.
///
/// `call` receives a system's stable machine id. A failure becomes a
/// `system_errors` entry rather than failing the whole read: one unreachable
/// host must not hide what the others hold.
pub async fn gather<T, F, Fut>(ctx: &ToolCtx, local: Vec<T>, call: F) -> Gathered<T>
where
    T: Send + 'static,
    F: Fn(String, ToolCtx) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = anyhow::Result<Vec<T>>> + Send,
{
    let call = Arc::new(call);
    let mut set = tokio::task::JoinSet::new();
    let mut system_errors = Vec::new();
    let remotes = remote_systems(ctx, &mut system_errors).await;
    for (id, name) in remotes {
        let ctx = ctx.clone();
        let call = Arc::clone(&call);
        set.spawn(async move {
            match within_deadline(call(id, ctx)).await {
                Ok(rows) => Ok(rows),
                // Named, because an error that does not say which system it is
                // about cannot be acted on.
                Err(e) => Err(format!("{name}: {e:#}")),
            }
        });
    }

    let mut rows = local;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(mut got)) => rows.append(&mut got),
            Ok(Err(why)) => system_errors.push(why),
            Err(e) => system_errors.push(format!("fan-out task failed: {e}")),
        }
    }
    system_errors.sort();
    Gathered {
        rows,
        system_errors,
    }
}

pub const SYSTEM_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

async fn within_deadline<T>(fut: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::time::timeout(SYSTEM_DEADLINE, fut)
        .await
        .unwrap_or_else(|_| {
            Err(crate::OrcaError::new(
                crate::ErrorKind::Timeout,
                format!("did not answer within {}s", SYSTEM_DEADLINE.as_secs()),
            )
            .into())
        })
}

pub async fn gather_cached<T, F, Fut>(
    ctx: &ToolCtx,
    cache: &'static crate::swr::Swr<Vec<T>>,
    view: &str,
    local: Vec<T>,
    call: F,
) -> Gathered<T>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(String, ToolCtx) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<Vec<T>>> + Send + 'static,
{
    let call = Arc::new(call);
    let mut set = tokio::task::JoinSet::new();
    let mut system_errors = Vec::new();
    let remotes = remote_systems(ctx, &mut system_errors).await;
    for (id, name) in remotes {
        let key = crate::swr::caller_scoped_key(&id, ctx, view);
        let ctx = ctx.for_shared_fetch();
        let call = Arc::clone(&call);
        set.spawn(async move {
            let cached = cache
                .read(&key, move || within_deadline(call(id.clone(), ctx.clone())))
                .await;
            (name, cached)
        });
    }
    let mut rows = local;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((name, cached)) => match &cached.value {
                Some(got) => rows.extend(got.iter().cloned()),
                None => system_errors.push(format!("{name}: {}", cached.missing_reason())),
            },
            Err(e) => system_errors.push(format!("fan-out task failed: {e}")),
        }
    }
    system_errors.sort();
    Gathered {
        rows,
        system_errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallerIdentity, PeerRef, RemoteExec};
    use std::sync::Mutex;

    struct Roster {
        peers: Vec<PeerRef>,
        /// Ids actually dialed, so a test can prove the local one was not.
        dialed: Mutex<Vec<String>>,
        fail: Option<String>,
    }

    #[async_trait::async_trait]
    impl RemoteExec for Roster {
        async fn peers(&self) -> anyhow::Result<Vec<PeerRef>> {
            Ok(self.peers.clone())
        }
        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            _caller: Option<CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.dialed.lock().unwrap().push(peer.to_string());
            if self.fail.as_deref() == Some(peer) {
                anyhow::bail!("unreachable");
            }
            Ok(serde_json::Value::Null)
        }
    }

    fn peer(id: &str, name: &str, is_local: bool) -> PeerRef {
        PeerRef {
            id: id.into(),
            name: name.into(),
            is_local,
        }
    }

    fn cfg() -> Arc<crate::config::Config> {
        use std::path::PathBuf;
        Arc::new(crate::config::Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: crate::config::Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/test.db"),
            ports: Default::default(),
        })
    }

    fn ctx_with(roster: Arc<Roster>) -> ToolCtx {
        let mut ctx = ToolCtx::new(cfg());
        ctx.register_service::<Arc<dyn RemoteExec>>(roster as Arc<dyn RemoteExec>);
        ctx
    }

    #[tokio::test]
    async fn the_local_system_is_never_listed_as_remote() {
        let r = Arc::new(Roster {
            peers: vec![peer("id-m", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let got = remote_systems(&ctx_with(r), &mut Vec::new()).await;
        assert_eq!(got, vec![("id-w".to_string(), "willow".to_string())]);
    }

    #[tokio::test]
    async fn no_transport_is_not_an_empty_fleet() {
        let ctx = ToolCtx::new(cfg());
        let mut system_errors = Vec::new();
        assert!(remote_systems(&ctx, &mut system_errors).await.is_empty());
        assert!(system_errors.is_empty());
        let out = gather(&ctx, vec![1, 2], |_, _| async { Ok(vec![99]) }).await;
        assert_eq!(out.rows, vec![1, 2], "local rows must survive untouched");
        assert!(out.system_errors.is_empty());
    }

    #[tokio::test]
    async fn the_local_system_is_never_dialed() {
        let r = Arc::new(Roster {
            peers: vec![peer("", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let ctx = ctx_with(Arc::clone(&r));
        let out = gather(&ctx, vec!["local"], |id, ctx| async move {
            let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
            svc.exec(&id, "t", serde_json::Value::Null, None, None)
                .await?;
            Ok(vec!["remote"])
        })
        .await;
        let dialed = r.dialed.lock().unwrap().clone();
        assert_eq!(dialed, vec!["id-w"], "only the remote system may be dialed");
        assert!(out.rows.contains(&"local"));
        assert!(out.rows.contains(&"remote"));
    }

    #[tokio::test]
    async fn one_unreachable_system_does_not_hide_the_others() {
        let r = Arc::new(Roster {
            peers: vec![
                peer("", "mint", true),
                peer("id-w", "willow", false),
                peer("id-f", "freyr", false),
            ],
            dialed: Mutex::new(Vec::new()),
            fail: Some("id-f".into()),
        });
        let ctx = ctx_with(r);
        let out = gather(&ctx, vec!["local".to_string()], |id, ctx| async move {
            let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
            svc.exec(&id, "t", serde_json::Value::Null, None, None)
                .await?;
            Ok(vec![format!("row-from-{id}")])
        })
        .await;
        assert!(out.rows.contains(&"row-from-id-w".to_string()));
        assert_eq!(out.system_errors.len(), 1);
        assert!(
            out.system_errors[0].starts_with("freyr:"),
            "the error must name the system: {:?}",
            out.system_errors
        );
    }

    struct Recording(Mutex<Vec<Option<String>>>);

    #[async_trait::async_trait]
    impl RemoteExec for Recording {
        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            caller: Option<crate::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.0.lock().unwrap().push(caller.map(|c| c.username));
            Ok(serde_json::Value::Null)
        }
    }

    struct Probe;

    impl crate::OrcaToolDef for Probe {
        const NAME: &'static str = "probe.detail";
        const DESCRIPTION: &'static str = "";
        type Args = ();
        type Output = ();
    }

    #[tokio::test]
    async fn exec_at_forwards_the_verified_caller_not_the_host_operator() {
        let rec = Arc::new(Recording(Mutex::new(Vec::new())));
        let mut ctx = ToolCtx::new(cfg()).with_auth(crate::CallerIdentity {
            user_id: "u-host".into(),
            username: "host_admin".into(),
            role: "admin".into(),
            can_mutate: true,
        });
        ctx.set_verified_caller(Some(crate::CallerIdentity {
            user_id: "u-alice".into(),
            username: "alice".into(),
            role: "member".into(),
            can_mutate: false,
        }));
        ctx.register_service::<Arc<dyn RemoteExec>>(rec.clone());
        exec_at::<Probe>("peer-a", &(), &ctx).await.unwrap();
        assert_eq!(*rec.0.lock().unwrap(), vec![Some("alice".to_string())]);

        let bare = {
            let mut c = ToolCtx::new(cfg()).with_auth(crate::CallerIdentity {
                user_id: "u-host".into(),
                username: "host_admin".into(),
                role: "admin".into(),
                can_mutate: true,
            });
            c.register_service::<Arc<dyn RemoteExec>>(rec.clone());
            c.register_service(crate::mesh_relay::RelayingPeer("peer-b".into()));
            c
        };
        exec_at::<Probe>("peer-a", &(), &bare).await.unwrap();
        assert_eq!(rec.0.lock().unwrap().last(), Some(&None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cached_fan_out_answers_without_waiting_on_a_slow_system() {
        static CACHE: std::sync::LazyLock<crate::swr::Swr<Vec<&'static str>>> =
            std::sync::LazyLock::new(|| crate::swr::Swr::per_system(std::time::Duration::ZERO));
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let r = Arc::new(Roster {
            peers: vec![peer("", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let ctx = ctx_with(r);
        let slow_after_first = |_: String, _: ToolCtx| async {
            if CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            Ok(vec!["remote"])
        };
        let started = tokio::time::Instant::now();
        let cold = gather_cached(&ctx, &CACHE, "", vec!["local"], slow_after_first).await;
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
        assert_eq!(cold.rows, vec!["local"]);
        assert_eq!(cold.system_errors, vec!["willow: warming".to_owned()]);
        CACHE.until_settled(1).await;
        let warm = gather_cached(&ctx, &CACHE, "", vec!["local"], slow_after_first).await;
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
        assert!(warm.rows.contains(&"remote"));
        assert!(warm.system_errors.is_empty());
    }

    struct NoRoster;

    #[async_trait::async_trait]
    impl RemoteExec for NoRoster {
        async fn peers(&self) -> anyhow::Result<Vec<PeerRef>> {
            anyhow::bail!("peer table unreadable")
        }
        #[expect(clippy::disallowed_types, reason = "RemoteExec carries wire JSON")]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            _caller: Option<CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::Value::Null)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unreadable_roster_is_reported_by_every_fan_out() {
        static CACHE: std::sync::LazyLock<crate::swr::Swr<Vec<u8>>> =
            std::sync::LazyLock::new(|| crate::swr::Swr::per_system(std::time::Duration::ZERO));
        let mut ctx = ToolCtx::new(cfg());
        ctx.register_service::<Arc<dyn RemoteExec>>(Arc::new(NoRoster));
        let expected = vec!["mesh roster unavailable: peer table unreadable".to_owned()];
        let live = gather(&ctx, vec![1], |_, _| async { Ok(vec![2]) }).await;
        assert_eq!(live.rows, vec![1]);
        assert_eq!(live.system_errors, expected);
        let cached = gather_cached(&ctx, &CACHE, "", vec![1], |_, _| async { Ok(vec![2]) }).await;
        assert_eq!(cached.rows, vec![1]);
        assert_eq!(cached.system_errors, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_system_that_never_answers_is_cut_off_at_the_deadline() {
        let r = Arc::new(Roster {
            peers: vec![peer("", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let ctx = ctx_with(r);
        let out = gather(&ctx, vec![1], |_, _| async {
            std::future::pending::<()>().await;
            Ok(vec![2])
        })
        .await;
        assert_eq!(out.rows, vec![1]);
        assert_eq!(out.system_errors.len(), 1);
        assert!(
            out.system_errors[0].starts_with("willow:"),
            "{:?}",
            out.system_errors
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cached_fan_out_answers_never_cross_callers() {
        static CACHE: std::sync::LazyLock<crate::swr::Swr<Vec<String>>> =
            std::sync::LazyLock::new(|| {
                crate::swr::Swr::per_system(std::time::Duration::from_mins(1))
            });
        let r = Arc::new(Roster {
            peers: vec![peer("", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let as_role = |role: &str| {
            ctx_with(Arc::clone(&r)).with_auth(CallerIdentity {
                user_id: format!("u-{role}"),
                username: role.into(),
                role: role.into(),
                can_mutate: false,
            })
        };
        let rows_seen_by_role = |_: String, ctx: ToolCtx| async move {
            let role = ctx.caller().map(|c| c.role).unwrap_or_default();
            if role == "viewer" {
                anyhow::bail!("denied for {role}");
            }
            Ok(vec![format!("secret-for-{role}")])
        };
        gather_cached(&as_role("viewer"), &CACHE, "", vec![], rows_seen_by_role).await;
        gather_cached(&as_role("admin"), &CACHE, "", vec![], rows_seen_by_role).await;
        CACHE.until_settled(2).await;
        let viewer = gather_cached(&as_role("viewer"), &CACHE, "", vec![], rows_seen_by_role).await;
        let admin = gather_cached(&as_role("admin"), &CACHE, "", vec![], rows_seen_by_role).await;
        let viewer_again =
            gather_cached(&as_role("viewer"), &CACHE, "", vec![], rows_seen_by_role).await;
        assert_eq!(admin.rows, vec!["secret-for-admin".to_owned()]);
        assert!(admin.system_errors.is_empty(), "{:?}", admin.system_errors);
        for denied in [viewer, viewer_again] {
            assert!(denied.rows.is_empty());
            assert!(denied.system_errors[0].contains("denied for viewer"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cached_fan_out_views_never_share_answers() {
        static CACHE: std::sync::LazyLock<crate::swr::Swr<Vec<String>>> =
            std::sync::LazyLock::new(|| {
                crate::swr::Swr::per_system(std::time::Duration::from_mins(1))
            });
        let ctx = ctx_with(Arc::new(Roster {
            peers: vec![peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        }));
        for view in ["kind=a", "kind=b"] {
            gather_cached(&ctx, &CACHE, view, vec![], move |_, _| {
                std::future::ready(Ok(vec![view.to_owned()]))
            })
            .await;
        }
        CACHE.until_settled(2).await;
        for view in ["kind=a", "kind=b"] {
            let got = gather_cached(&ctx, &CACHE, view, vec![], |_, _| async {
                Ok(vec!["unused".to_owned()])
            })
            .await;
            assert_eq!(got.rows, vec![view.to_owned()]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_cached_fan_out_never_forwards_another_requests_correlation_id() {
        static CACHE: std::sync::LazyLock<crate::swr::Swr<Vec<String>>> =
            std::sync::LazyLock::new(|| {
                crate::swr::Swr::per_system(std::time::Duration::from_mins(1))
            });
        let r = Arc::new(Roster {
            peers: vec![peer("", "mint", true), peer("id-w", "willow", false)],
            dialed: Mutex::new(Vec::new()),
            fail: None,
        });
        let mut ctx = ctx_with(r);
        ctx.set_correlation_id(Some("first-request".into()));
        ctx.set_dry_run(true);
        let seen = |_, ctx: ToolCtx| async move {
            Ok(vec![format!(
                "{:?}/{}",
                ctx.correlation_id(),
                ctx.dry_run()
            )])
        };
        gather_cached(&ctx, &CACHE, "", vec![], seen).await;
        CACHE.until_settled(1).await;
        let out = gather_cached(&ctx, &CACHE, "", vec![], seen).await;
        assert_eq!(out.rows, vec!["None/false".to_owned()]);
    }
}
