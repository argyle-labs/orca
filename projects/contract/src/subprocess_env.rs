use std::sync::{Arc, LazyLock, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(description = "One environment variable a provider exposes to spawned subprocesses.")]
pub struct EnvVar {
    pub key: String,
    pub value: String,
}

pub trait EnvProvider: Send + Sync {
    fn name(&self) -> &str;
    fn env(&self) -> Result<Vec<EnvVar>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn EnvProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn EnvProvider>) {
    if let Ok(mut reg) = GLOBAL.write() {
        reg.retain(|p| p.name() != provider.name());
        reg.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn EnvProvider>> {
    GLOBAL.read().map(|r| r.clone()).unwrap_or_default()
}

pub fn deregister_provider(name: &str) -> bool {
    if let Ok(mut reg) = GLOBAL.write() {
        let before = reg.len();
        reg.retain(|p| p.name() != name);
        return reg.len() != before;
    }
    false
}

pub fn collect() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for p in providers() {
        match p.env() {
            Ok(vars) => {
                for v in vars {
                    out.retain(|(k, _)| k != &v.key);
                    out.push((v.key, v.value));
                }
            }
            Err(e) => {
                tracing::warn!(provider = %p.name(), error = %e, "subprocess_env provider failed; skipping");
            }
        }
    }
    out
}

#[cfg(feature = "in-process")]
type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync,
>;

pub const ENV_OP: &str = "env";

pub fn dispatch_op(
    provider: &dyn EnvProvider,
    op: &str,
    _args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ENV_OP => {
            let vars = provider.env().map_err(op_failed)?;
            encode_reply(&vars)
        }
        other => Err(op_error(format!("unknown subprocess_env op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(EnvProviderProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct EnvProviderProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl EnvProvider for EnvProviderProxy {
    fn name(&self) -> &str {
        &self.name
    }
    fn env(&self) -> Result<Vec<EnvVar>> {
        let out = (self.invoke)(
            ENV_OP,
            serde_json::json!({}),
            crate::invocation_scope::capture("subprocess_env", &self.name),
        )
        .map_err(|e| {
            anyhow::anyhow!(
                "subprocess_env '{}' invoke failed: {}",
                self.name,
                crate::render_invoke_error(&e)
            )
        })?;
        Ok(serde_json::from_value(out)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str, Vec<EnvVar>);
    impl EnvProvider for Fixed {
        fn name(&self) -> &str {
            self.0
        }
        fn env(&self) -> Result<Vec<EnvVar>> {
            Ok(self.1.clone())
        }
    }
    struct Failing(&'static str);
    impl EnvProvider for Failing {
        fn name(&self) -> &str {
            self.0
        }
        fn env(&self) -> Result<Vec<EnvVar>> {
            anyhow::bail!("boom")
        }
    }

    fn ev(k: &str, v: &str) -> EnvVar {
        EnvVar {
            key: k.into(),
            value: v.into(),
        }
    }

    #[test]
    fn collect_merges_and_later_wins_and_skips_failures() {
        if let Ok(mut reg) = GLOBAL.write() {
            reg.clear();
        }
        register_provider(Arc::new(Fixed(
            "a",
            vec![ev("DOCKER_HOST", "unix:///a.sock")],
        )));
        register_provider(Arc::new(Failing("b")));
        register_provider(Arc::new(Fixed(
            "c",
            vec![ev("DOCKER_HOST", "tcp://c:2376")],
        )));

        let env = collect();
        assert_eq!(
            env.iter().filter(|(k, _)| k == "DOCKER_HOST").count(),
            1,
            "duplicate key not collapsed: {env:?}"
        );
        assert_eq!(
            env.iter()
                .find(|(k, _)| k == "DOCKER_HOST")
                .map(|(_, v)| v.as_str()),
            Some("tcp://c:2376")
        );

        assert!(deregister_provider("a"));
        assert!(deregister_provider("c"));
        assert!(!deregister_provider("b_gone"));
        if let Ok(mut reg) = GLOBAL.write() {
            reg.clear();
        }
    }
}
