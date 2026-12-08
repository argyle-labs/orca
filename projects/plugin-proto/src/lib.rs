//! Out-of-process plugin wire protocol.
//!
//! A plugin is a child process of the orca daemon connected over a Unix-domain
//! socket. This crate defines the frames that cross that socket and a
//! length-prefixed JSON codec for them. See `docs/OUT-OF-PROCESS-PLUGINS.md`.
//!
//! Two directions share one connection:
//!
//! * **orca → plugin**: [`Frame::Invoke`] a tool, [`Frame::CapResult`] answer a
//!   capability call, [`Frame::Welcome`]/[`Frame::Shutdown`] lifecycle.
//! * **plugin → orca**: [`Frame::Hello`] handshake, [`Frame::Result`] answer an
//!   invoke, [`Frame::Cap`] request a host capability, [`Frame::Log`].
//!
//! `id` correlates request↔response *within each direction* (monotonic per
//! direction). Tool args/results and capability payloads are carried as
//! [`serde_json::Value`] — the transport-dynamic boundary, exactly as today's
//! FFI passes them as JSON strings; per-tool typing happens above this layer
//! against the declared schemas.

// The tool `args`/`value` and capability payloads are the transport-dynamic
// boundary: their concrete type is per-tool and is validated ABOVE this layer
// against each tool's declared JSON Schema — exactly as today's FFI carries them
// as an opaque `args_json` string. Modeling them as `Value` here (rather than
// double-encoding JSON inside a String) keeps the wire clean; per clippy.toml
// this is the sanctioned use of the escape hatch, scoped to this transport crate.
#![allow(clippy::disallowed_types)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, Read, Write};

pub mod session;
pub use session::{Caps, serve};

/// Wire-protocol version. Compatibility is negotiated at the handshake by
/// MAJOR: a plugin and daemon interoperate iff their protocol majors match.
/// This replaces the compiled `abi_stable` layout/version gate — a plugin built
/// against protocol `1.x` connects to any daemon on `1.y`.
pub const PROTOCOL_VERSION: &str = "1.0";

pub const API_SURFACE_FORMAT: &str = "orca.api-surface/v1";

pub const MAX_API_SURFACE_BYTES: usize = 4 * 1024 * 1024;

pub const MAX_API_SURFACES: usize = 16;

/// Largest frame we will read, guarding against a corrupt/hostile length
/// prefix. Tool payloads are small JSON; 64 MiB is generous.
pub const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;

/// One tool the plugin contributes. The JSON shape matches the existing
/// `ToolDef` that already crosses the FFI as a string, so porting is lossless.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDef {
    /// Stable UUIDv7 committed in the plugin's source; `None` from a plugin
    /// that has not adopted tool ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    /// JSON Schema (Draft 2020-12) for the tool's args.
    pub input_schema: Value,
    /// JSON Schema for the tool's output.
    pub output_schema: Value,
    /// Role required to invoke the tool (`any`/`read`/`admin`). `None` from a
    /// plugin built before roles crossed the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Whether the tool executes by default and plans under `dryRun: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execute_gated: Option<bool>,
    /// Declared risk (`low`/`medium`/`high`); `None` from a plugin built before
    /// the manifest carried it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run_aware: bool,
    /// Whether the tool writes to an external managed system, which a
    /// `can_mutate` identity may invoke despite an `admin` role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_mutation: Option<bool>,
    /// Whether the tool is refused over `mesh/exec`, so a paired peer cannot
    /// run it on this host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reaches: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_callable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_admin: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiSurfaceRef {
    pub name: String,
    pub sha256: String,
    pub format: String,
}

pub const API_CALL_PLANNED: &str = "api_call_planned";
/// `CapResult.error_kind` for an `http.request` that hit its timeout.
pub const HTTP_TIMEOUT: &str = "http_timeout";
/// `CapResult.error_kind` for an `http.request` that could not connect
/// (refused, DNS failure, unreachable).
pub const HTTP_CONNECT: &str = "http_connect";
/// `CapResult.error_kind` for an `http.request` whose server certificate did
/// not match `pin_sha256`.
pub const HTTP_PIN_MISMATCH: &str = "http_pin_mismatch";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ApiCallPlan {
    pub method: String,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub body: Value,
    pub endpoint: String,
    pub route: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiCall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    pub op: String,
    pub endpoint: String,
    #[serde(default = "empty_args")]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub tool: String,
    #[serde(default = "empty_args")]
    pub args: Value,
}

fn empty_args() -> Value {
    Value::Object(serde_json::Map::new())
}

/// The identity an [`Frame::Invoke`] acts for, resolved by the daemon from the
/// request itself (REST session, MCP auth, or a verified mesh caller token).
/// Never the daemon's own operator identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedCaller {
    pub user_id: String,
    pub username: String,
    pub role: String,
    #[serde(default)]
    pub can_mutate: bool,
}

/// A single frame on the wire. `kind` tags the variant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    /// plugin → orca, first frame after connect. Declares identity + surface.
    Hello {
        /// Wire-protocol semver the plugin was built against.
        protocol: String,
        /// Plugin name (== `target_software`; the catalog/install key).
        plugin: String,
        /// Plugin's own semantic version.
        version: String,
        #[serde(default)]
        manifest: Vec<ToolDef>,
        /// The plugin's domain backends (topology / unit / host_facts / …),
        /// each element the **verbatim** backend-def JSON the daemon parses into
        /// its own `BackendDef`. Carried as opaque `Value` — not a proto struct —
        /// so every field of the daemon's richer shape (kind / runtime /
        /// endpoint / capabilities / …) survives the wire losslessly, exactly as
        /// it already does across the cdylib FFI as a JSON string.
        #[serde(default)]
        backends: Vec<Value>,
        /// Declared SQL schema, verbatim (applied by the daemon). `null` = none.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        schema: Value,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        api_surfaces: Vec<ApiSurfaceRef>,
        /// Count of `#[orca_tool]`s linked into the plugin binary. Absent from
        /// plugins built before it existed, so the daemon skips the check then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inventory_count: Option<usize>,
    },
    /// orca → plugin, accepts the handshake. Lists capabilities the daemon offers.
    Welcome {
        protocol: String,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    /// orca → plugin: invoke a tool. `id` is the daemon's request id. `caller`
    /// is absent when the request carried no verified identity; omitted on the
    /// wire then, so older plugins see the frame unchanged.
    Invoke {
        id: u64,
        tool: String,
        args: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<VerifiedCaller>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        call_chain: Vec<String>,
        /// The daemon itself made this call (no user behind it). With no
        /// `caller` and no `system`, the call is unattributed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        system: bool,
    },
    /// plugin → orca: result of an [`Frame::Invoke`] with the matching `id`.
    Result {
        id: u64,
        ok: bool,
        /// The tool output when `ok`; when not `ok`, optionally the structured
        /// `OrcaError` (kind, code, remediation) behind `error`.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The failure's `contract::ErrorKind` (snake_case) when the plugin knows
        /// it, so the host can answer e.g. a 400 instead of a 500. Absent from
        /// older plugins; an unrecognized kind is treated as absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_kind: Option<String>,
    },
    /// plugin → orca: call a host capability. `id` is the plugin's request id;
    /// `invoke` is the id of the [`Frame::Invoke`] the call serves, absent from
    /// older plugins.
    Cap {
        id: u64,
        cap: String,
        args: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invoke: Option<u64>,
    },
    /// orca → plugin: result of a [`Frame::Cap`] with the matching `id`.
    CapResult {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_kind: Option<String>,
    },
    /// orca → plugin: one chunk of a STREAMING capability's result, correlated
    /// to the plugin's [`Frame::Cap`] by `id`. A streaming capability answers a
    /// `Cap` with zero or more `CapStreamChunk` frames (each carrying an opaque
    /// `data` payload — an HTTP body slice, an SSE event, a log line) followed by
    /// exactly one [`Frame::CapStreamEnd`]. This is purely additive: a plugin
    /// that only ever makes one-shot capability calls never sees these frames,
    /// and the daemon only emits them for a capability the plugin opted into by
    /// name (e.g. `http.stream`). `seq` is a monotonic per-stream index so the
    /// plugin can detect a gap; the first chunk is `seq == 0`.
    CapStreamChunk {
        id: u64,
        seq: u64,
        data: Value,
    },
    /// orca → plugin: terminates a streaming capability's chunk sequence for
    /// `id`. `ok == false` carries a mid-stream failure in `error` (the plugin
    /// treats already-delivered chunks as valid but the stream as truncated).
    /// After this frame no further chunk for `id` will arrive.
    CapStreamEnd {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    SurfaceGet {
        id: u64,
        name: String,
    },
    Surface {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// plugin → orca: structured log line (fire-and-forget, no `id`).
    Log {
        level: String,
        msg: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        fields: Value,
    },
    /// orca → plugin: begin graceful shutdown.
    Shutdown,
}

/// `msg` of the [`Frame::Log`] a plugin sends while a tool runs, so the host's
/// idle timeout only fires on a silent plugin. A trace-level `Log` keeps it
/// harmless to hosts that predate it.
pub const HEARTBEAT_MSG: &str = "orca.heartbeat";

impl Frame {
    pub fn heartbeat() -> Self {
        Frame::Log {
            level: "trace".into(),
            msg: HEARTBEAT_MSG.into(),
            fields: Value::Null,
        }
    }
}

/// Whether two protocol version strings interoperate — MAJOR must match.
/// Missing/malformed versions are treated as incompatible (fail closed).
pub fn protocol_compatible(a: &str, b: &str) -> bool {
    fn major(v: &str) -> Option<u64> {
        v.split('.').next()?.trim().parse().ok()
    }
    match (major(a), major(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("frame exceeds MAX_FRAME_BYTES ({len} > {max})")]
    TooLarge { len: u32, max: u32 },
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Handshake / session-level protocol violation (unexpected frame, version
    /// mismatch, peer closed mid-exchange).
    #[error("protocol: {0}")]
    Handshake(String),
}

/// Serialize a frame to its on-wire bytes: `u32` LE length prefix + JSON body.
pub fn encode(frame: &Frame) -> Result<Vec<u8>, ProtoError> {
    let body = serde_json::to_vec(frame)?;
    let len = u32::try_from(body.len()).map_err(|_| ProtoError::TooLarge {
        len: u32::MAX,
        max: MAX_FRAME_BYTES,
    })?;
    if len > MAX_FRAME_BYTES {
        return Err(ProtoError::TooLarge {
            len,
            max: MAX_FRAME_BYTES,
        });
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Write one frame to a blocking writer.
pub fn write_frame<W: Write>(w: &mut W, frame: &Frame) -> Result<(), ProtoError> {
    let bytes = encode(frame)?;
    w.write_all(&bytes)?;
    w.flush()?;
    Ok(())
}

/// Read one frame from a blocking reader. Returns `Ok(None)` on a clean EOF at
/// a frame boundary (peer closed) so callers can end their loop without error.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Option<Frame>, ProtoError> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len_buf);
    if len > MAX_FRAME_BYTES {
        return Err(ProtoError::TooLarge {
            len,
            max: MAX_FRAME_BYTES,
        });
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    let frame = serde_json::from_slice(&body)?;
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roundtrip(f: &Frame) {
        let bytes = encode(f).unwrap();
        // length prefix is correct
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        assert_eq!(len as usize, bytes.len() - 4);
        let mut cur = std::io::Cursor::new(bytes);
        let got = read_frame(&mut cur).unwrap().unwrap();
        assert_eq!(&got, f);
    }

    #[test]
    fn tool_def_without_id_parses_and_omits_id_when_serialized() {
        let old = json!({
            "name": "x.y", "description": "", "input_schema": {}, "output_schema": {}
        });
        let def: ToolDef = serde_json::from_value(old).unwrap();
        assert_eq!(def.id, None);
        assert!(serde_json::to_value(&def).unwrap().get("id").is_none());
    }

    #[test]
    fn frames_roundtrip() {
        roundtrip(&Frame::Hello {
            protocol: "1.0".into(),
            plugin: "proxmox".into(),
            version: "0.1.1-rc.3".into(),
            manifest: vec![ToolDef {
                id: Some("019a5c1e-7b3a-7c4d-8e2f-0123456789ab".into()),
                name: "proxmox.get_facts".into(),
                description: "host facts".into(),
                input_schema: json!({"type": "object"}),
                output_schema: json!({"type": "object"}),
                role: Some("admin".into()),
                execute_gated: Some(true),
                risk: None,
                dry_run_aware: false,
                data_mutation: Some(true),
                local_only: Some(true),
                reaches: vec!["proxmox.vm_stop".into()],
                tool_calls: Vec::new(),
                tool_callable: None,
                remote_admin: None,
            }],
            backends: vec![json!({
                "domain": "host_facts",
                "name": "proxmox",
                "invoke_prefix": "proxmox",
                "kind": "",
                "runtime": "",
                "endpoint": "",
            })],
            schema: Value::Null,
            api_surfaces: vec![ApiSurfaceRef {
                name: "pve".into(),
                sha256: "ab".repeat(32),
                format: "orca.api-surface/v1".into(),
            }],
            inventory_count: Some(3),
        });
        roundtrip(&Frame::SurfaceGet {
            id: 7,
            name: "pve".into(),
        });
        roundtrip(&Frame::Surface {
            id: 7,
            ok: true,
            body: "{}".into(),
            error: None,
        });
        roundtrip(&Frame::Surface {
            id: 8,
            ok: false,
            body: String::new(),
            error: Some("unknown surface".into()),
        });
        roundtrip(&Frame::Invoke {
            id: 42,
            tool: "proxmox.get_facts".into(),
            args: json!({"node": "frigg"}),
            caller: None,
            call_chain: Vec::new(),
            system: false,
        });
        roundtrip(&Frame::Invoke {
            id: 43,
            tool: "proxmox.get_facts".into(),
            args: json!({}),
            caller: Some(VerifiedCaller {
                user_id: "u1".into(),
                username: "alice".into(),
                role: "admin".into(),
                can_mutate: true,
            }),
            call_chain: Vec::new(),
            system: false,
        });
        roundtrip(&Frame::Result {
            id: 42,
            ok: true,
            value: json!({"cluster": "yggdrasil"}),
            error: None,
            error_kind: None,
        });
        roundtrip(&Frame::Cap {
            id: 1,
            cap: "http.request".into(),
            args: json!({"method": "GET", "url": "https://x"}),
            invoke: Some(42),
        });
        roundtrip(&Frame::CapStreamChunk {
            id: 1,
            seq: 0,
            data: json!({"bytes": [104, 105]}),
        });
        roundtrip(&Frame::CapStreamEnd {
            id: 1,
            ok: true,
            error: None,
        });
        roundtrip(&Frame::CapStreamEnd {
            id: 1,
            ok: false,
            error: Some("upstream reset".into()),
        });
        roundtrip(&Frame::Shutdown);
    }

    #[test]
    fn invoke_without_caller_omits_the_field() {
        let body = serde_json::to_value(Frame::Invoke {
            id: 1,
            tool: "t.x".into(),
            args: json!({}),
            caller: None,
            call_chain: Vec::new(),
            system: false,
        })
        .unwrap();
        assert!(body.get("caller").is_none(), "{body}");
    }

    #[test]
    fn old_invoke_frame_decodes_with_no_caller() {
        let old = br#"{"kind":"invoke","id":9,"tool":"t.x","args":{"a":1}}"#;
        let f: Frame = serde_json::from_slice(old).unwrap();
        assert_eq!(
            f,
            Frame::Invoke {
                id: 9,
                tool: "t.x".into(),
                args: json!({"a": 1}),
                caller: None,
                call_chain: Vec::new(),
                system: false,
            }
        );
    }

    /// An older plugin's decoder knows only `{id, tool, args}`; the extra
    /// `caller` key must not break it.
    #[test]
    fn invoke_with_caller_decodes_in_an_old_shape() {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum OldFrame {
            Invoke { id: u64, tool: String, args: Value },
        }
        let bytes = serde_json::to_vec(&Frame::Invoke {
            id: 2,
            tool: "t.x".into(),
            args: json!({}),
            caller: Some(VerifiedCaller {
                user_id: "u1".into(),
                username: "alice".into(),
                role: "member".into(),
                can_mutate: false,
            }),
            call_chain: Vec::new(),
            system: false,
        })
        .unwrap();
        let OldFrame::Invoke { id, tool, args } = serde_json::from_slice(&bytes).unwrap();
        assert_eq!((id, tool.as_str(), args), (2, "t.x", json!({})));
    }

    #[test]
    fn old_hello_decodes_with_no_api_surfaces() {
        let old = br#"{"kind":"hello","protocol":"1.0","plugin":"p","version":"1","manifest":[],"backends":[]}"#;
        let Frame::Hello { api_surfaces, .. } = serde_json::from_slice(old).unwrap() else {
            panic!("not a hello")
        };
        assert!(api_surfaces.is_empty());
    }

    #[test]
    fn hello_without_api_surfaces_omits_the_field() {
        let body = serde_json::to_value(Frame::Hello {
            protocol: "1.0".into(),
            plugin: "p".into(),
            version: "1".into(),
            manifest: vec![],
            backends: vec![],
            schema: Value::Null,
            api_surfaces: vec![],
            inventory_count: None,
        })
        .unwrap();
        assert!(body.get("api_surfaces").is_none(), "{body}");
    }

    #[test]
    fn hello_with_api_surfaces_decodes_in_an_old_shape() {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum OldFrame {
            Hello {
                plugin: String,
                manifest: Vec<ToolDef>,
            },
        }
        let bytes = serde_json::to_vec(&Frame::Hello {
            protocol: "1.0".into(),
            plugin: "p".into(),
            version: "1".into(),
            manifest: vec![],
            backends: vec![],
            schema: Value::Null,
            api_surfaces: vec![ApiSurfaceRef {
                name: "s".into(),
                sha256: "00".into(),
                format: "f".into(),
            }],
            inventory_count: None,
        })
        .unwrap();
        let OldFrame::Hello { plugin, manifest } = serde_json::from_slice(&bytes).unwrap();
        assert_eq!((plugin.as_str(), manifest.len()), ("p", 0));
    }

    #[test]
    fn old_tool_def_decodes_with_no_role() {
        let old = br#"{"name":"t.x","description":"d","input_schema":{},"output_schema":{}}"#;
        let d: ToolDef = serde_json::from_slice(old).unwrap();
        assert_eq!(
            (d.role, d.execute_gated, d.data_mutation),
            (None, None, None)
        );
        assert_eq!(d.risk, None);
        let with_risk = br#"{"name":"t.x","description":"d","input_schema":{},"output_schema":{},"risk":"high"}"#;
        let d: ToolDef = serde_json::from_slice(with_risk).unwrap();
        assert_eq!(d.risk.as_deref(), Some("high"));
    }

    #[test]
    fn clean_eof_is_none() {
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        assert!(read_frame(&mut empty).unwrap().is_none());
    }

    #[test]
    fn oversize_length_rejected() {
        let mut bytes = (MAX_FRAME_BYTES + 1).to_le_bytes().to_vec();
        bytes.push(0);
        let mut cur = std::io::Cursor::new(bytes);
        assert!(matches!(
            read_frame(&mut cur),
            Err(ProtoError::TooLarge { .. })
        ));
    }

    #[test]
    fn protocol_compat_by_major() {
        assert!(protocol_compatible("1.0", "1.7"));
        assert!(protocol_compatible("1.0", "1.0"));
        assert!(!protocol_compatible("1.0", "2.0"));
        assert!(!protocol_compatible("1.0", "garbage"));
    }
}
