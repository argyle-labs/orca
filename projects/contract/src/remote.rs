use anyhow::Result;
use utils::json::JsonRpcValue;

#[orca_macros::object(no_schema, verbatim)]
pub struct CallerIdentity {
    pub user_id: String,
    pub username: String,
    pub role: String,
    #[orca(default)]
    pub can_mutate: bool,
    #[orca(default)]
    pub tool_domain: Option<crate::tool_domain::ToolDomain>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPersonSession;

impl CallerIdentity {
    #[must_use]
    pub fn satisfies(&self, required: &str) -> bool {
        crate::roles::satisfies(&self.role, required)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRef {
    pub id: String,
    pub name: String,
    pub is_local: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RemoteCallOrigin {
    pub caller: Option<CallerIdentity>,
    pub correlation_id: Option<String>,
}

#[async_trait::async_trait]
pub trait RemoteExec: Send + Sync {
    async fn peers(&self) -> Result<Vec<PeerRef>> {
        Ok(Vec::new())
    }

    async fn exec(
        &self,
        peer: &str,
        tool: &str,
        args: JsonRpcValue,
        origin: RemoteCallOrigin,
    ) -> Result<JsonRpcValue>;

    async fn refresh_peer_runtime(&self, _peer: &str) -> Result<()> {
        Ok(())
    }

    fn attaches_ca_proof(&self) -> bool {
        false
    }

    async fn host_addresses(&self, _peer: Option<&str>) -> Result<Vec<std::net::IpAddr>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "in-process")]
    use serde_json::json;

    #[cfg(feature = "in-process")]
    struct EchoExec;

    #[cfg(feature = "in-process")]
    #[async_trait::async_trait]
    impl RemoteExec for EchoExec {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: JsonRpcValue,
            origin: RemoteCallOrigin,
        ) -> Result<JsonRpcValue> {
            let RemoteCallOrigin {
                caller,
                correlation_id: _correlation_id,
            } = origin;
            Ok(json!({
                "peer": peer,
                "tool": tool,
                "args": args,
                "caller_user": caller.map(|c| c.user_id),
            }))
        }
    }

    fn caller(role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: "u".into(),
            username: "n".into(),
            role: role.into(),
            can_mutate: false,
            tool_domain: None,
        }
    }

    #[test]
    fn caller_satisfies_uses_tier_order() {
        assert!(caller("admin").satisfies("admin"));
        assert!(caller("super-admin").satisfies("admin"));
        assert!(!caller("read").satisfies("admin"));
        assert!(!caller("bogus").satisfies("read"));
        assert!(!caller("admin").satisfies("bogus"));
    }

    #[test]
    fn caller_identity_is_clone_and_debug() {
        let c = CallerIdentity {
            user_id: "u1".into(),
            username: "scott".into(),
            role: "admin".into(),
            can_mutate: false,
            tool_domain: None,
        };
        let d = c.clone();
        assert_eq!(d.user_id, "u1");
        assert_eq!(d.username, "scott");
        assert_eq!(d.role, "admin");
        assert!(format!("{c:?}").contains("scott"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn exec_round_trips_caller_and_args() {
        let t = EchoExec;
        let out = t
            .exec(
                "peerA",
                "systems.get",
                json!({"x": 1}),
                RemoteCallOrigin {
                    caller: Some(CallerIdentity {
                        user_id: "u1".into(),
                        username: "scott".into(),
                        role: "admin".into(),
                        can_mutate: false,
                        tool_domain: None,
                    }),
                    correlation_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(out["peer"], "peerA");
        assert_eq!(out["tool"], "systems.get");
        assert_eq!(out["args"], json!({"x": 1}));
        assert_eq!(out["caller_user"], "u1");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn refresh_peer_runtime_default_is_noop_ok() {
        let t = EchoExec;
        t.refresh_peer_runtime("peerA").await.unwrap();
    }
}
