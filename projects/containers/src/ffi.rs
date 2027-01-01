use container_runtime::RuntimeAdapterSeam;

use crate::register_entry;

pub use container_runtime::DOMAIN;

pub use contract::seam::InvokeThunk;

#[must_use]
#[inline(never)]
pub const fn link() -> &'static [&'static str] {
    &[DOMAIN]
}

contract::seam::inventory::submit! {
    contract::seam::SeamDomain::bound(
        DOMAIN,
        |binding: contract::seam::SeamBinding<'_>| {
            register_entry(Some(binding.def.name.clone()), RuntimeAdapterSeam::proxy(&binding)?);
            Ok(())
        },
        crate::deregister_adapter,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use container_runtime::seam_proxy::changes_containers;
    use container_runtime::{RuntimeAdapter, RuntimeAdapterSeam};
    use contract::seam::{InvokeThunk, ResolvedIds, SeamBinding};
    use plugin_abi::BackendDef;

    use super::DOMAIN;

    fn proxy() -> Arc<dyn RuntimeAdapter> {
        proxy_answering(Arc::new(|op, _, _| match op {
            "logs" => Ok(serde_json::json!("")),
            _ => Ok(serde_json::Value::Null),
        }))
    }

    fn proxy_answering(invoke: InvokeThunk) -> Arc<dyn RuntimeAdapter> {
        let def = BackendDef {
            domain: DOMAIN.to_owned(),
            name: "docker".to_owned(),
            kind: "docker".to_owned(),
            ..Default::default()
        };
        RuntimeAdapterSeam::proxy(&SeamBinding {
            software: "",
            def: &def,
            invoke,
            resolved_ids: &ResolvedIds::new(),
        })
        .unwrap()
    }

    #[test]
    fn an_unknown_runtime_kind_is_refused() {
        let def = BackendDef {
            domain: DOMAIN.to_owned(),
            name: "odd".to_owned(),
            kind: "odd".to_owned(),
            ..Default::default()
        };
        let err = RuntimeAdapterSeam::proxy(&SeamBinding {
            software: "",
            def: &def,
            invoke: Arc::new(|_, _, _| Ok(serde_json::Value::Null)),
            resolved_ids: &ResolvedIds::new(),
        })
        .err()
        .unwrap();
        assert_eq!(err.to_string(), "unknown container runtime kind 'odd'");
    }

    #[tokio::test]
    async fn a_start_through_the_proxy_expires_the_listing() {
        crate::LOCAL_LISTING
            .refresh("proxy-start", || async {
                Ok((Vec::new(), Vec::new(), Vec::new()))
            })
            .await;
        proxy().start("c1").await.unwrap();
        assert!(
            crate::LOCAL_LISTING
                .peek("proxy-start")
                .is_some_and(|c| c.stale && c.value.is_some())
        );
    }

    #[tokio::test]
    async fn a_failed_start_through_the_proxy_still_expires_the_listing() {
        crate::LOCAL_LISTING
            .refresh("proxy-failed-start", || async {
                Ok((Vec::new(), Vec::new(), Vec::new()))
            })
            .await;
        let failing = proxy_answering(Arc::new(|_, _, _| Err(serde_json::json!("refused"))));
        failing.start("c1").await.unwrap_err();
        assert!(
            crate::LOCAL_LISTING
                .peek("proxy-failed-start")
                .is_some_and(|c| c.stale && c.value.is_some())
        );
    }

    #[test]
    fn only_container_writes_change_containers() {
        for op in ["start", "stop", "restart", "exec", "attempt_unwedge"] {
            assert!(changes_containers(op), "{op}");
        }
        for op in ["set_engine_log_policy", "recreate"] {
            assert!(changes_containers(op), "{op}");
        }
        for op in ["list", "inspect", "logs", "observe", "probe_liveness"] {
            assert!(!changes_containers(op), "{op}");
        }
    }
}
