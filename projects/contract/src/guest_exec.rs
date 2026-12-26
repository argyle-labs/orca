use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

pub const DEFAULT_POLL_INTERVAL_MS: u64 = 500;

pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 1_048_576;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[schemars(
    description = "Locates one guest in a provider's own namespace. Kept transport-agnostic: the proxmox VM backend reads `scope` as the PVE endpoint, `node` as the PVE node, and `id` as the vmid; a docker backend would read `scope` as the docker host and `id` as the container; an ssh backend reads `id` as the host. The provider interprets the fields — core never parses them."
)]
pub struct GuestRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Provider-scoped locator of the host/cluster the guest lives in (a PVE endpoint name, a docker host). `None` for a single-target provider."
    )]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Node within the scope (a PVE node). Providers that don't nest ignore it."
    )]
    pub node: Option<String>,
    #[schemars(
        description = "The guest's provider-native id (a PVE vmid, a container id/name, a host)."
    )]
    pub id: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Default)]
#[schemars(
    description = "A command to run inside a guest, plus the loop policy the provider honours."
)]
pub struct ExecRequest {
    #[schemars(
        description = "Program + arguments. **Never a secret** — argv is world-visible inside the guest (`/proc`) and in the guest-agent + PVE task logs. Pass sensitive input over [`input_data`](ExecRequest::input_data) instead."
    )]
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Bytes fed to the process's stdin. The sanctioned channel for sensitive input. Redacted from this type's `Debug`."
    )]
    pub input_data: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Overall deadline in **milliseconds**. `None` = [`DEFAULT_TIMEOUT_MS`]."
    )]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Interval between status polls in **milliseconds**. `None` = [`DEFAULT_POLL_INTERVAL_MS`]. Ignored by a synchronous transport."
    )]
    pub poll_interval_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Per-stream cap on captured output in **bytes**. `None` = [`DEFAULT_MAX_OUTPUT_BYTES`]."
    )]
    pub max_output_bytes: Option<u64>,
}

impl ExecRequest {
    #[must_use]
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)
    }
    #[must_use]
    pub fn poll_interval_ms(&self) -> u64 {
        self.poll_interval_ms.unwrap_or(DEFAULT_POLL_INTERVAL_MS)
    }
    #[must_use]
    pub fn max_output_bytes(&self) -> u64 {
        self.max_output_bytes.unwrap_or(DEFAULT_MAX_OUTPUT_BYTES)
    }
}

impl std::fmt::Debug for ExecRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecRequest")
            .field("command", &self.command)
            .field(
                "input_data",
                &self
                    .input_data
                    .as_ref()
                    .map(|d| format!("<{} bytes>", d.len())),
            )
            .field("timeout_ms", &self.timeout_ms)
            .field("poll_interval_ms", &self.poll_interval_ms)
            .field("max_output_bytes", &self.max_output_bytes)
            .finish()
    }
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "The result of a [`GuestExec::exec`] — blocking from the caller's view.")]
pub struct ExecOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Process exit code, when it terminated normally. `None` if it was killed by a signal (see [`signal`](ExecOutput::signal)) or timed out before exiting."
    )]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Signal/exception number, when the process was abnormally terminated."
    )]
    pub signal: Option<i64>,
    #[schemars(description = "Captured stdout (UTF-8 lossy), up to the request's output cap.")]
    pub stdout: String,
    #[schemars(description = "Captured stderr (UTF-8 lossy), up to the request's output cap.")]
    pub stderr: String,
    #[serde(default)]
    #[schemars(
        description = "The deadline elapsed before the process exited; output is whatever was captured up to that point and `exit_code` is `None`."
    )]
    pub timed_out: bool,
    #[serde(flatten)]
    pub truncated: OutputTruncation,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputTruncation {
    #[serde(default, rename = "stdoutTruncated", alias = "stdout_truncated")]
    #[schemars(description = "stdout was truncated (by the guest agent or by the output cap).")]
    pub stdout: bool,
    #[serde(default, rename = "stderrTruncated", alias = "stderr_truncated")]
    #[schemars(description = "stderr was truncated (by the guest agent or by the output cap).")]
    pub stderr: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Default)]
#[schemars(
    description = "A file to write into a guest, with optional POSIX mode/owner. NOTE: not every transport sets mode/owner natively (the QEMU guest agent's `file-write` writes content only), so a provider that lacks native support applies them with a chained `chmod`/`chown` exec after the write. When `mode`/`owner` are `None` the guest's defaults (the agent's effective umask/uid) apply."
)]
pub struct WriteFileRequest {
    #[schemars(description = "Absolute path inside the guest.")]
    pub path: String,
    #[schemars(
        description = "File contents. May carry a secret — redacted from this type's `Debug`."
    )]
    pub contents: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "POSIX mode as an octal string (e.g. `\"0640\"`). Applied via a chained `chmod` when the transport can't set it at write time."
    )]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Owner as `user` or `user:group`. Applied via a chained `chown` when the transport can't set it at write time."
    )]
    pub owner: Option<String>,
}

impl std::fmt::Debug for WriteFileRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteFileRequest")
            .field("path", &self.path)
            .field("contents", &format!("<{} bytes>", self.contents.len()))
            .field("mode", &self.mode)
            .field("owner", &self.owner)
            .finish()
    }
}

pub trait GuestExec: Send + Sync {
    fn name(&self) -> &str;

    fn exec(&self, guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>>;

    fn write_file(&self, guest: GuestRef, req: WriteFileRequest) -> BoxFuture<'_, Result<()>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn GuestExec>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn GuestExec>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn GuestExec>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn provider(name: &str) -> Option<Arc<dyn GuestExec>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|p| p.name() == name)
        .cloned()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn exec(provider_name: &str, guest: GuestRef, req: ExecRequest) -> Result<ExecOutput> {
    let p = provider(provider_name)
        .ok_or_else(|| anyhow::anyhow!("no guest_exec provider named '{provider_name}'"))?;
    targeted(provider_name, p.exec(guest, req)).await
}

pub async fn write_file(provider_name: &str, guest: GuestRef, req: WriteFileRequest) -> Result<()> {
    let p = provider(provider_name)
        .ok_or_else(|| anyhow::anyhow!("no guest_exec provider named '{provider_name}'"))?;
    targeted(provider_name, p.write_file(guest, req)).await
}

#[cfg(feature = "in-process")]
async fn targeted<T>(provider_name: &str, f: BoxFuture<'_, Result<T>>) -> Result<T> {
    crate::invocation_scope::targeting("guest_exec", provider_name, f).await
}

#[cfg(not(feature = "in-process"))]
async fn targeted<T>(_provider_name: &str, f: BoxFuture<'_, Result<T>>) -> Result<T> {
    f.await
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Args for the `exec` op.")]
pub struct ExecArgs {
    pub guest: GuestRef,
    pub request: ExecRequest,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Args for the `write_file` op.")]
pub struct WriteFileArgs {
    pub guest: GuestRef,
    pub request: WriteFileRequest,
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

pub const EXEC_OP: &str = "exec";
pub const WRITE_FILE_OP: &str = "write_file";

pub async fn dispatch_op(
    provider: &dyn GuestExec,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        EXEC_OP => {
            let a: ExecArgs = decode_args(op, args)?;
            let out = provider.exec(a.guest, a.request).await.map_err(op_failed)?;
            encode_reply(&out)
        }
        WRITE_FILE_OP => {
            let a: WriteFileArgs = decode_args(op, args)?;
            provider
                .write_file(a.guest, a.request)
                .await
                .map_err(op_failed)?;
            Ok(JsonRpcValue::Null)
        }
        other => Err(op_error(format!("unknown guest_exec op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(GuestExecProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct GuestExecProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl GuestExecProxy {
    fn call<T: for<'de> Deserialize<'de>>(
        &self,
        op: &'static str,
        args: JsonRpcValue,
    ) -> BoxFuture<'_, Result<T>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("guest_exec", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow::anyhow!("guest_exec '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "guest_exec '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("guest_exec '{name}' {op} returned invalid JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
impl GuestExec for GuestExecProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn exec(&self, guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>> {
        let args = serde_json::to_value(ExecArgs {
            guest,
            request: req,
        })
        .unwrap_or_else(|_| serde_json::json!({}));
        self.call(EXEC_OP, args)
    }

    fn write_file(&self, guest: GuestRef, req: WriteFileRequest) -> BoxFuture<'_, Result<()>> {
        let args = serde_json::to_value(WriteFileArgs {
            guest,
            request: req,
        })
        .unwrap_or_else(|_| serde_json::json!({}));
        self.call(WRITE_FILE_OP, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeGuest {
        name: String,
    }

    impl GuestExec for FakeGuest {
        fn name(&self) -> &str {
            &self.name
        }
        fn exec(&self, guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>> {
            Box::pin(async move {
                Ok(ExecOutput {
                    exit_code: Some(0),
                    signal: None,
                    stdout: format!("ran {:?} on {}", req.command, guest.id),
                    stderr: String::new(),
                    timed_out: false,
                    truncated: OutputTruncation::default(),
                })
            })
        }
        fn write_file(
            &self,
            _guest: GuestRef,
            _req: WriteFileRequest,
        ) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn request_defaults_resolve_from_constants() {
        let r = ExecRequest {
            command: vec!["echo".into(), "hi".into()],
            ..Default::default()
        };
        assert_eq!(r.timeout_ms(), DEFAULT_TIMEOUT_MS);
        assert_eq!(r.poll_interval_ms(), DEFAULT_POLL_INTERVAL_MS);
        assert_eq!(r.max_output_bytes(), DEFAULT_MAX_OUTPUT_BYTES);
    }

    #[test]
    fn debug_redacts_stdin_and_file_contents() {
        let r = ExecRequest {
            command: vec!["cat".into()],
            input_data: Some(b"super-secret-token".to_vec()),
            ..Default::default()
        };
        let dbg = format!("{r:?}");
        assert!(
            !dbg.contains("super-secret-token"),
            "stdin must be redacted"
        );
        assert!(dbg.contains("<18 bytes>"));

        let w = WriteFileRequest {
            path: "/etc/x".into(),
            contents: b"password=hunter2".to_vec(),
            mode: Some("0600".into()),
            owner: None,
        };
        let dbg = format!("{w:?}");
        assert!(!dbg.contains("hunter2"), "file contents must be redacted");
        assert!(dbg.contains("<16 bytes>"));
    }

    #[tokio::test]
    async fn register_route_and_deregister() {
        register_provider(Arc::new(FakeGuest {
            name: "guest-test".into(),
        }));
        let out = exec(
            "guest-test",
            GuestRef {
                id: "104".into(),
                node: Some("n1".into()),
                scope: Some("pve".into()),
            },
            ExecRequest {
                command: vec!["uname".into(), "-a".into()],
                ..Default::default()
            },
        )
        .await
        .expect("routes to provider");
        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("104"));

        assert!(
            exec("nope", GuestRef::default(), ExecRequest::default())
                .await
                .is_err()
        );
        assert!(deregister_provider("guest-test"));
    }

    #[tokio::test]
    async fn dispatch_op_routes_exec_and_write_file() {
        let g = FakeGuest {
            name: "disp".into(),
        };
        let out = dispatch_op(
            &g,
            EXEC_OP,
            serde_json::json!({
                "guest": {"id": "200"},
                "request": {"command": ["true"]}
            }),
        )
        .await
        .expect("exec dispatches");
        assert_eq!(out["exitCode"], serde_json::json!(0));

        let w = dispatch_op(
            &g,
            WRITE_FILE_OP,
            serde_json::json!({
                "guest": {"id": "200"},
                "request": {"path": "/tmp/x", "contents": [104, 105]}
            }),
        )
        .await
        .expect("write_file dispatches");
        assert_eq!(w, JsonRpcValue::Null);

        assert!(
            dispatch_op(&g, "teleport", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn routed_calls_target_their_provider() {
        use crate::invocation_scope::VerbCaller;
        use crate::invocation_scope::testing::{core_verb, verb as core_verb_of};
        struct Deregister;
        impl Drop for Deregister {
            fn drop(&mut self) {
                deregister_provider("guest-exec-target");
            }
        }
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let thunk: InvokeThunk = Arc::new(move |_op: &str, _args, call| {
            record.lock().unwrap().push(call.map(|c| {
                let verb = c.verb().unwrap();
                (c.targeted(), verb.role(), verb.caller().role.clone())
            }));
            Err(serde_json::json!("refused"))
        });
        register_from_def("guest-exec-target".into(), thunk).unwrap();
        let _deregister = Deregister;
        let verb = core_verb_of(
            VerbCaller {
                user_id: "u".into(),
                username: "u".into(),
                role: "admin".into(),
                can_mutate: true,
            },
            "user",
            crate::invocation_scope::VerbGates::NONE,
        );
        let guest = || GuestRef {
            scope: None,
            node: None,
            id: "100".into(),
        };
        core_verb(verb, async {
            assert!(
                exec("guest-exec-target", guest(), ExecRequest::default())
                    .await
                    .is_err()
            );
            assert!(
                write_file("guest-exec-target", guest(), WriteFileRequest::default())
                    .await
                    .is_err()
            );
        })
        .await;
        let received = Some((true, "user", "admin".to_owned()));
        assert_eq!(*seen.lock().unwrap(), vec![received.clone(), received]);
    }
}
