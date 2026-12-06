//! The one core path to a runtime adapter's `start`/`stop`/`restart`. Every
//! caller-bearing request is authorized here, the verified caller is handed to
//! the adapter, and the attempt is written to the `audit` target.

use container_runtime::RuntimeAdapter;
use contract::CallerIdentity;

pub const REQUIRED_ROLE: &str = "admin";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleOp {
    Start,
    Stop,
    Restart,
}

impl LifecycleOp {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Start => "container.start",
            Self::Stop => "container.stop",
            Self::Restart => "container.restart",
        }
    }
}

/// `caller: None` is orca's own daemon acting under its remediation policy.
pub async fn run(
    adapter: &dyn RuntimeAdapter,
    op: LifecycleOp,
    id: &str,
    caller: Option<&CallerIdentity>,
) -> anyhow::Result<()> {
    let verb = op.verb();
    if let Some(c) = caller
        && !c.satisfies(REQUIRED_ROLE)
    {
        return Err(contract::OrcaError::forbidden(utils::refusal::deny(
            verb,
            &format!(
                "requires role '{REQUIRED_ROLE}'; caller '{}' has '{}'",
                c.username, c.role
            ),
        ))
        .into());
    }
    let result = match op {
        LifecycleOp::Start => adapter.start(id, caller).await,
        LifecycleOp::Stop => adapter.stop(id, caller).await,
        LifecycleOp::Restart => adapter.restart(id, caller).await,
    };
    tracing::info!(
        target: "audit",
        caller = caller.map_or("orca", |c| c.username.as_str()),
        caller_id = caller.map_or("", |c| c.user_id.as_str()),
        verb,
        runtime = adapter.kind().as_str(),
        container = id,
        ok = result.is_ok(),
        "container lifecycle"
    );
    result.map_err(|e| anyhow::anyhow!("{verb} {id}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use container_runtime::{AdapterError, Container, ListFilter, LogTail, RuntimeKind};
    use derive::orca_async;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(&'static str, String, Option<String>)>>,
    }

    impl Recorder {
        fn record(&self, op: &'static str, id: &str, caller: Option<&CallerIdentity>) {
            self.calls.lock().unwrap().push((
                op,
                id.to_string(),
                caller.map(|c| c.username.clone()),
            ));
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
        async fn start(
            &self,
            id: &str,
            caller: Option<&CallerIdentity>,
        ) -> Result<(), AdapterError> {
            self.record("start", id, caller);
            Ok(())
        }
        async fn stop(
            &self,
            id: &str,
            caller: Option<&CallerIdentity>,
        ) -> Result<(), AdapterError> {
            self.record("stop", id, caller);
            Ok(())
        }
        async fn restart(
            &self,
            id: &str,
            caller: Option<&CallerIdentity>,
        ) -> Result<(), AdapterError> {
            self.record("restart", id, caller);
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    fn who(name: &str, role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: format!("{name}-id"),
            username: name.into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    const OPS: [LifecycleOp; 3] = [LifecycleOp::Start, LifecycleOp::Stop, LifecycleOp::Restart];

    #[tokio::test]
    async fn a_non_admin_caller_is_refused_and_never_reaches_the_adapter() {
        let adapter = Recorder::default();
        let mallory = who("mallory", "member");
        for op in OPS {
            let err = run(&adapter, op, "web", Some(&mallory))
                .await
                .expect_err("member must be refused");
            let oe = err
                .downcast_ref::<contract::OrcaError>()
                .expect("typed refusal");
            assert_eq!(oe.kind, contract::ErrorKind::Forbidden);
            let text = err.to_string();
            assert!(
                !text.contains("admin") && !text.contains("member"),
                "{text}"
            );
        }
        assert!(adapter.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_verified_caller_reaches_the_adapter() {
        let adapter = Recorder::default();
        let alice = who("alice", "admin");
        for op in OPS {
            run(&adapter, op, "web", Some(&alice)).await.expect("admin");
        }
        run(&adapter, LifecycleOp::Start, "db", None)
            .await
            .expect("daemon");
        let calls = adapter.calls.lock().unwrap().clone();
        let alice = Some("alice".to_string());
        assert_eq!(
            calls,
            vec![
                ("start", "web".to_string(), alice.clone()),
                ("stop", "web".to_string(), alice.clone()),
                ("restart", "web".to_string(), alice),
                ("start", "db".to_string(), None),
            ]
        );
    }

    #[derive(Clone, Default)]
    struct Sink(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn every_lifecycle_call_writes_an_audit_record() {
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let adapter = Recorder::default();
        tracing::subscriber::with_default(subscriber, || {
            // Another test thread may have cached this callsite as uninterested.
            tracing::callsite::rebuild_interest_cache();
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(run(
                &adapter,
                LifecycleOp::Restart,
                "web",
                Some(&who("alice", "admin")),
            ))
            .expect("admin");
        });
        let log = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("audit"), "{log}");
        assert!(log.contains("container lifecycle"), "{log}");
        assert!(log.contains("container.restart"), "{log}");
        assert!(log.contains("alice"), "{log}");
    }
}
