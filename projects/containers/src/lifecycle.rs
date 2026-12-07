//! The one core path to a runtime adapter's `start`/`stop`/`restart`. Every
//! request is authorized here, the principal is handed to the adapter for
//! attribution, and the attempt is written to the `audit` target.

use container_runtime::RuntimeAdapter;
pub use contract::container_lifecycle::{LifecycleOp, Outcome, Principal, authorize, record};

pub async fn run(
    adapter: &dyn RuntimeAdapter,
    op: LifecycleOp,
    id: &str,
    principal: &Principal,
) -> anyhow::Result<()> {
    let runtime = adapter.kind().as_str();
    authorize(&op, principal, runtime, id)?;
    let result = match op {
        LifecycleOp::Start => adapter.start_as(id, principal).await,
        LifecycleOp::Stop => adapter.stop_as(id, principal).await,
        LifecycleOp::Restart => adapter.restart_as(id, principal).await,
        _ => anyhow::bail!("{} is not an adapter lifecycle call", op.verb()),
    };
    record(&op, principal, runtime, id, Outcome::of(&result));
    result.map_err(|e| anyhow::anyhow!("{} {id}: {e}", op.verb()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use container_runtime::{AdapterError, Container, ListFilter, LogTail, RuntimeKind};
    use contract::CallerIdentity;
    use derive::orca_async;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(&'static str, String, Principal)>>,
    }

    impl Recorder {
        fn record(&self, op: &'static str, id: &str, principal: &Principal) {
            self.calls
                .lock()
                .unwrap()
                .push((op, id.to_string(), principal.clone()));
        }
    }

    #[orca_async]
    impl RuntimeAdapter for Recorder {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Docker
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, id: &str) -> Result<(), AdapterError> {
            self.record("start", id, &Principal::Unknown);
            Ok(())
        }
        async fn stop(&self, id: &str) -> Result<(), AdapterError> {
            self.record("stop", id, &Principal::Unknown);
            Ok(())
        }
        async fn restart(&self, id: &str) -> Result<(), AdapterError> {
            self.record("restart", id, &Principal::Unknown);
            Ok(())
        }
        async fn start_as(&self, id: &str, p: &Principal) -> Result<(), AdapterError> {
            self.record("start", id, p);
            Ok(())
        }
        async fn stop_as(&self, id: &str, p: &Principal) -> Result<(), AdapterError> {
            self.record("stop", id, p);
            Ok(())
        }
        async fn restart_as(&self, id: &str, p: &Principal) -> Result<(), AdapterError> {
            self.record("restart", id, p);
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    /// Implements only the original methods, as a plugin built before
    /// `*_as` existed does.
    #[derive(Default)]
    struct Legacy {
        starts: Mutex<Vec<String>>,
    }

    #[orca_async]
    impl RuntimeAdapter for Legacy {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Docker
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, id: &str) -> Result<(), AdapterError> {
            self.starts.lock().unwrap().push(id.to_string());
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    pub(crate) fn who(name: &str, role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: format!("{name}-id"),
            username: name.into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    const OPS: [LifecycleOp; 3] = [LifecycleOp::Start, LifecycleOp::Stop, LifecycleOp::Restart];

    #[tokio::test]
    async fn a_non_admin_or_unknown_principal_is_refused_and_never_reaches_the_adapter() {
        let adapter = Recorder::default();
        let mallory = Principal::User(who("mallory", "member"));
        for (principal, kind) in [
            (&mallory, contract::ErrorKind::Forbidden),
            (&Principal::Unknown, contract::ErrorKind::Unauthorized),
        ] {
            for op in OPS {
                let err = run(&adapter, op, "web", principal)
                    .await
                    .expect_err("must be refused");
                let oe = err
                    .downcast_ref::<contract::OrcaError>()
                    .expect("typed refusal");
                assert_eq!(oe.kind, kind);
                let text = err.to_string();
                assert!(
                    !text.contains("admin") && !text.contains("member"),
                    "{text}"
                );
            }
        }
        assert!(adapter.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_principal_reaches_the_adapter() {
        let adapter = Recorder::default();
        let alice = Principal::User(who("alice", "admin"));
        for op in OPS {
            run(&adapter, op, "web", &alice).await.expect("admin");
        }
        run(&adapter, LifecycleOp::Start, "db", &Principal::Daemon)
            .await
            .expect("daemon");
        let calls = adapter.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                ("start", "web".to_string(), alice.clone()),
                ("stop", "web".to_string(), alice.clone()),
                ("restart", "web".to_string(), alice),
                ("start", "db".to_string(), Principal::Daemon),
            ]
        );
    }

    #[tokio::test]
    async fn an_adapter_without_the_as_methods_still_runs() {
        let adapter = Legacy::default();
        run(&adapter, LifecycleOp::Start, "web", &Principal::Daemon)
            .await
            .expect("default start_as reaches start");
        assert_eq!(*adapter.starts.lock().unwrap(), vec!["web".to_string()]);
    }

    #[derive(Clone, Default)]
    pub(crate) struct Sink(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Run `fut` on a fresh runtime with a subscriber capturing every line.
    pub(crate) fn audit_log<F: std::future::Future>(fut: impl FnOnce() -> F) -> String {
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    // Concurrent tests register the audit callsite with no
                    // subscriber; re-evaluate its interest right before use.
                    tracing::callsite::rebuild_interest_cache();
                    fut().await;
                });
        });
        String::from_utf8(sink.0.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn every_lifecycle_call_writes_an_audit_record() {
        let adapter = Recorder::default();
        let log = audit_log(|| async {
            run(
                &adapter,
                LifecycleOp::Restart,
                "web",
                &Principal::User(who("alice", "admin")),
            )
            .await
            .expect("admin");
        });
        assert!(log.contains("container lifecycle"), "{log}");
        assert!(log.contains("container.restart"), "{log}");
        assert!(log.contains("alice"), "{log}");
        assert!(
            log.contains("ok=true") && log.contains("refused=false"),
            "{log}"
        );
    }

    #[test]
    fn a_refusal_writes_an_audit_record_naming_the_role() {
        let adapter = Recorder::default();
        let log = audit_log(|| async {
            run(
                &adapter,
                LifecycleOp::Stop,
                "web",
                &Principal::User(who("mallory", "member")),
            )
            .await
            .expect_err("refused");
        });
        assert!(log.contains("container lifecycle"), "{log}");
        assert!(log.contains("container.stop"), "{log}");
        assert!(log.contains("mallory") && log.contains("member"), "{log}");
        assert!(
            log.contains("ok=false") && log.contains("refused=true"),
            "{log}"
        );
        let refusal = log
            .lines()
            .find(|l| l.contains("authorization refused"))
            .expect("refusal logged");
        assert!(
            !refusal.contains("admin") && !refusal.contains("member"),
            "the refusal detail, which dev mode shows the caller, names a role: {refusal}"
        );
    }

    #[test]
    fn a_newline_in_a_field_cannot_forge_an_audit_record() {
        let adapter = Recorder::default();
        let log = audit_log(|| async {
            run(
                &adapter,
                LifecycleOp::Start,
                "web\nINFO audit: container lifecycle caller=\"root\"",
                &Principal::User(who("alice", "admin")),
            )
            .await
            .expect("admin");
        });
        let records = log
            .lines()
            .filter(|l| l.contains("container lifecycle"))
            .count();
        assert_eq!(records, 1, "{log}");
    }
}
