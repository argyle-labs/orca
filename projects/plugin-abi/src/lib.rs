use schemars::Schema;

fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    <Option<T> as serde::Deserialize>::deserialize(d)
}

fn non_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = <String as serde::Deserialize>::deserialize(d)?;
    if value.is_empty() {
        return Err(serde::de::Error::custom("must not be empty"));
    }
    Ok(value)
}

#[derive::orca_struct(copy, eq, ord, rename_all = "kebab-case")]
pub enum ToolRole {
    Any,
    Read,
    Admin,
    SuperAdmin,
}

impl ToolRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Read => "read",
            Self::Admin => "admin",
            Self::SuperAdmin => "super-admin",
        }
    }

    #[must_use]
    pub fn parse(role: &str) -> Option<Self> {
        [Self::Any, Self::Read, Self::Admin, Self::SuperAdmin]
            .into_iter()
            .find(|r| r.as_str() == role)
    }
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct ToolDef {
    #[serde(deserialize_with = "non_empty")]
    pub id: String,
    pub name: String,
    pub description: String,
    pub input_schema: Schema,
    pub output_schema: Schema,
    pub role: ToolRole,
    pub risk: String,
    pub flags: Vec<ToolFlag>,
    pub reaches: Vec<String>,
    pub tool_calls: Vec<String>,
}

impl ToolDef {
    #[must_use]
    pub fn has(&self, flag: ToolFlag) -> bool {
        self.flags.contains(&flag)
    }
}

#[derive::orca_struct(no_schema, copy, eq, rename_all = "snake_case")]
pub enum ToolFlag {
    Ungated,
    DryRunAware,
    DataMutation,
    RemoteDispatchable,
    ToolCallable,
    RemoteAdmin,
    Sensitive,
}

#[derive::orca_struct(no_schema, default, verbatim)]
pub struct BackendDef {
    pub domain: String,
    pub name: String,
    pub kind: String,
    pub runtime: String,
    pub endpoint: String,
    pub capabilities: Vec<String>,
    pub mount_style: String,
    pub net_fstypes: Vec<String>,
    #[serde(deserialize_with = "present")]
    pub default_source_port: Option<u16>,
    pub invoke_prefix: String,
    #[serde(deserialize_with = "present")]
    pub provisioning: Option<ProvisioningConfig>,
    pub data_roots: Vec<String>,
    pub reaches: Vec<String>,
    pub tool_calls: Vec<String>,
    pub backup_include: Vec<String>,
    pub backup_exclude: Vec<String>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A typed, per-runtime provisioning profile a deploy target advertises: the \"where/how\" a workload is placed and sized on that runtime, orthogonal to a [`WorkloadSpec`]'s \"what\". Core owns this shape — a variant per runtime, so a plugin never smuggles an opaque JSON blob or a plugin-owned kind through `BackendDef`. The `deploy_target` crate re-exports these types as its domain config (no duplicate shape); the loader threads a plugin's advertised value straight through registration to the registered target."
)]
pub enum ProvisioningConfig {
    #[orca(description = "Provisioning parameters for a Proxmox VM/LXC target (`pct`/`qm`).")]
    Proxmox(ProxmoxProvisioning),
}

#[derive::orca_struct(
    eq,
    default,
    verbatim,
    description = "Placement + sizing for a Proxmox VM/LXC deploy target. Carries exactly what a Proxmox provision needs beyond the generic [`WorkloadSpec`]: which node and endpoint to provision on, which storage to allocate the rootfs/disk from, and the CPU/memory sizing profile."
)]
pub struct ProxmoxProvisioning {
    #[orca(description = "Proxmox node the guest is provisioned on (e.g. `pve`).")]
    pub node: String,
    #[orca(description = "Cluster/API endpoint the node is reached through (non-secret).")]
    pub endpoint: String,
    #[orca(description = "Storage pool the rootfs / disk is allocated from (e.g. `local-lvm`).")]
    pub storage: String,
    #[orca(description = "CPU cores to allocate.")]
    pub cores: u32,
    #[orca(description = "Memory to allocate, in megabytes.")]
    pub memory_mb: u64,
}

#[derive::orca_struct(no_schema, eq, default, verbatim)]
pub struct ColumnDef {
    pub name: String,
    pub sql_type: String,
    #[serde(flatten)]
    pub constraints: ColumnConstraints,
    #[serde(deserialize_with = "present")]
    pub default: Option<String>,
    pub secret: bool,
}

#[derive::orca_struct(no_schema, copy, eq, default, verbatim)]
pub struct ColumnConstraints {
    pub not_null: bool,
    pub primary_key: bool,
}

#[derive::orca_struct(no_schema, eq, default, verbatim)]
pub struct IndexDef {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive::orca_struct(no_schema, eq, default, verbatim)]
pub struct TableDef {
    pub table: String,
    pub columns: Vec<ColumnDef>,
    pub indexes: Vec<IndexDef>,
}

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct SchemaDecl {
    #[serde(deserialize_with = "non_empty")]
    pub namespace: String,
    pub tables: Vec<TableDef>,
}

#[derive::orca_struct(no_schema, partial_eq, rename_all = "snake_case")]
#[serde(tag = "t", content = "v")]
pub enum DbValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Bool(bool),
    Blob(Vec<u8>),
}

pub type DbRow = std::collections::BTreeMap<String, DbValue>;

#[derive::orca_struct(no_schema, rename_all = "snake_case")]
#[serde(tag = "op")]
pub enum DbOp {
    List {
        namespace: String,
        table: String,
    },
    Get {
        namespace: String,
        table: String,
        key_col: String,
        key: String,
    },
    Insert {
        namespace: String,
        table: String,
        row: DbRow,
    },
    Update {
        namespace: String,
        table: String,
        key_col: String,
        row: DbRow,
    },
    Upsert {
        namespace: String,
        table: String,
        row: DbRow,
    },
    Delete {
        namespace: String,
        table: String,
        key_col: String,
        key: String,
    },
}

impl DbOp {
    #[must_use]
    pub fn namespace(&self) -> &str {
        match self {
            Self::List { namespace, .. }
            | Self::Get { namespace, .. }
            | Self::Insert { namespace, .. }
            | Self::Update { namespace, .. }
            | Self::Upsert { namespace, .. }
            | Self::Delete { namespace, .. } => namespace,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::List { .. } => "list",
            Self::Get { .. } => "get",
            Self::Insert { .. } => "insert",
            Self::Update { .. } => "update",
            Self::Upsert { .. } => "upsert",
            Self::Delete { .. } => "delete",
        }
    }
}

#[derive::orca_struct(no_schema, default, verbatim)]
pub struct DbReply {
    pub rows: Vec<DbRow>,
    pub affected: u64,
}

#[derive::orca_struct(no_schema, serialize_only, eq, hash, verbatim)]
#[serde(transparent)]
pub struct CredentialRef(String);

impl CredentialRef {
    pub fn parse(s: impl Into<String>) -> Result<Self, String> {
        let s = s.into();
        let valid = s.split_once("://").is_some_and(|(scheme, rest)| {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && !rest.is_empty()
                && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
                && !rest.split(['/', '\\']).any(|seg| seg == "..")
        });
        if valid {
            Ok(Self(s))
        } else {
            Err("a credential reference must be <scheme>://<path>".into())
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        self.0.split_once("://").map_or("", |(scheme, _)| scheme)
    }
}

impl<'de> serde::Deserialize<'de> for CredentialRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(<String as serde::Deserialize>::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
}

#[derive::orca_struct(no_schema, no_debug, rename_all = "snake_case")]
#[serde(tag = "op")]
pub enum SecretOp {
    Get {
        name: String,
    },
    Set {
        name: String,
        value: String,
        description: Option<String>,
    },
    Bind {
        name: String,
        reference: CredentialRef,
        description: Option<String>,
    },
    Exists {
        name: String,
    },
    Delete {
        name: String,
    },
}

impl SecretOp {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Get { name }
            | Self::Set { name, .. }
            | Self::Bind { name, .. }
            | Self::Exists { name }
            | Self::Delete { name } => name,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Get { .. } => "get",
            Self::Set { .. } => "set",
            Self::Bind { .. } => "bind",
            Self::Exists { .. } => "exists",
            Self::Delete { .. } => "delete",
        }
    }
}

impl std::fmt::Debug for SecretOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = f.debug_struct(self.kind());
        out.field("name", &self.name());
        if let Self::Bind { reference, .. } = self {
            out.field("reference", &reference.as_str());
        }
        out.finish_non_exhaustive()
    }
}

#[derive::orca_struct(no_schema, default, verbatim)]
pub struct SecretReply {
    #[serde(deserialize_with = "present")]
    pub value: Option<String>,
    pub found: bool,
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    #[serde(with = "b64")]
    pub body: Vec<u8>,
    #[serde(deserialize_with = "present")]
    pub timeout_ms: Option<u64>,
    pub insecure: bool,
    #[serde(deserialize_with = "present")]
    pub max_body_bytes: Option<u64>,
    pub follow_redirects: bool,
    #[serde(deserialize_with = "present")]
    pub connect_timeout_ms: Option<u64>,
    #[serde(deserialize_with = "present")]
    pub retry: Option<bool>,
    #[serde(deserialize_with = "present")]
    pub pin_sha256: Option<String>,
}

pub const LXC_EXEC: &str = "lxc.exec";

pub const LXC_PUSH: &str = "lxc.push";

pub const PRIVILEGED_APPLY: &str = "privileged.apply";

pub const TOOL_CALL: &str = "tool.call";

pub const REQUIRED_CAPABILITIES: &[&str] = &[LXC_EXEC, LXC_PUSH, PRIVILEGED_APPLY, TOOL_CALL];

#[derive::orca_struct(no_schema, eq, default, verbatim)]
pub struct HelperOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive::orca_struct(no_schema, default, verbatim)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    #[serde(with = "b64")]
    pub body: Vec<u8>,
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct HttpStreamRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    #[serde(deserialize_with = "present")]
    pub timeout_ms: Option<u64>,
    pub insecure: bool,
    pub follow_redirects: bool,
}

#[derive::orca_struct(no_schema, rename_all = "snake_case")]
#[serde(tag = "t")]
pub enum HttpStreamChunk {
    Head {
        status: u16,
        headers: Vec<(String, String)>,
    },
    Body {
        bytes: Vec<u8>,
    },
}

#[derive::orca_struct(no_schema, default, verbatim)]
pub struct AgentRegistration {
    pub name: String,
    pub agents_json: String,
    pub hooks_json: String,
    pub skills_json: String,
    pub commands_json: String,
    pub prompt_fragments_json: String,
}

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct WsOpen {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub insecure: bool,
    #[serde(deserialize_with = "present")]
    pub timeout_ms: Option<u64>,
    #[serde(deserialize_with = "present")]
    pub max_message_bytes: Option<u64>,
}

#[derive::orca_struct(no_schema, eq, rename_all = "snake_case")]
#[serde(tag = "t")]
pub enum WsChunk {
    Open {
        session: u64,
    },
    Text {
        text: String,
    },
    Binary {
        #[serde(with = "b64")]
        bytes: Vec<u8>,
    },
}

#[derive::orca_struct(no_schema, copy, eq, verbatim)]
pub struct WsRecv {
    pub session: u64,
    #[serde(deserialize_with = "present")]
    pub timeout_ms: Option<u64>,
}

#[derive::orca_struct(no_schema, eq, rename_all = "snake_case")]
pub enum WsPayload {
    Text(String),
    Binary(#[serde(with = "b64")] Vec<u8>),
}

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct WsSend {
    pub session: u64,
    #[serde(flatten)]
    pub payload: WsPayload,
}

#[derive::orca_struct(no_schema, copy, eq, verbatim)]
pub struct WsClose {
    pub session: u64,
    #[serde(deserialize_with = "present")]
    pub code: Option<u16>,
}

mod b64 {
    fn encode_sextet(v: u8) -> char {
        char::from(match v {
            0..=25 => b'A' + v,
            26..=51 => b'a' + (v - 26),
            52..=61 => b'0' + (v - 52),
            62 => b'+',
            _ => b'/',
        })
    }

    const fn decode_sextet(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    pub(crate) fn serialize<S: serde::Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= chunk.len() {
                    let [_, _, _, low] = (n >> (18 - 6 * i)).to_be_bytes();
                    out.push(encode_sextet(low & 63));
                } else {
                    out.push('=');
                }
            }
        }
        s.serialize_str(&out)
    }

    pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text: String = serde::Deserialize::deserialize(d)?;
        decode(&text).ok_or_else(|| serde::de::Error::custom("invalid base64"))
    }

    pub(super) fn decode(text: &str) -> Option<Vec<u8>> {
        let raw = text.as_bytes();
        if !raw.len().is_multiple_of(4) {
            return None;
        }
        let mut out = Vec::with_capacity(raw.len() / 4 * 3);
        for quad in raw.chunks(4) {
            let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
            if pad > 2 {
                return None;
            }
            let mut n = 0u32;
            for (i, &c) in quad.iter().enumerate() {
                let v = if i >= 4 - pad {
                    0
                } else {
                    u32::from(decode_sextet(c)?)
                };
                n |= v << (18 - 6 * i);
            }
            out.extend_from_slice(n.to_be_bytes().get(1..4 - pad)?);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_ref_accepts_only_scheme_references() {
        let r = CredentialRef::parse("op://orca/x/y").unwrap();
        assert_eq!(r.scheme(), "op");
        assert_eq!(r.as_str(), "op://orca/x/y");
        for bad in [
            "plain",
            "op://",
            "://x",
            "OP://orca/x",
            "op://orca/../x",
            "op://orca/x y",
        ] {
            assert!(CredentialRef::parse(bad).is_err(), "{bad}");
            assert!(
                serde_json::from_value::<CredentialRef>(json!(bad)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn bind_round_trips_and_carries_no_value() {
        let op = SecretOp::Bind {
            name: "p.main.key".into(),
            reference: CredentialRef::parse("op://orca/x/y").unwrap(),
            description: None,
        };
        let wire = serde_json::to_value(&op).unwrap();
        assert_eq!(wire["op"], "bind");
        assert_eq!(wire["reference"], "op://orca/x/y");
        let back: SecretOp = serde_json::from_value(wire).unwrap();
        assert_eq!(back.kind(), "bind");
        assert_eq!(back.name(), "p.main.key");
    }

    #[test]
    fn secret_op_debug_never_shows_a_value() {
        let op = SecretOp::Set {
            name: "p.main.key".into(),
            value: "hunter2".into(),
            description: None,
        };
        let shown = format!("{op:?}");
        assert!(shown.contains("p.main.key"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    fn tool_def() -> ToolDef {
        ToolDef {
            id: "0190a000-0000-7000-8000-000000000001".into(),
            name: "p.x".into(),
            description: "d".into(),
            input_schema: Schema::default(),
            output_schema: Schema::default(),
            role: ToolRole::Admin,
            risk: "medium".into(),
            flags: Vec::new(),
            reaches: Vec::new(),
            tool_calls: Vec::new(),
        }
    }

    #[test]
    fn tool_def_missing_policy_field_is_refused() {
        for field in ["id", "role", "risk", "flags"] {
            let mut body = serde_json::to_value(tool_def()).unwrap();
            body.as_object_mut().unwrap().remove(field);
            let err = serde_json::from_value::<ToolDef>(body).unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
    }

    #[test]
    fn tool_role_parses_exactly_and_an_empty_id_is_refused() {
        for (wire, role) in [
            ("any", ToolRole::Any),
            ("read", ToolRole::Read),
            ("admin", ToolRole::Admin),
            ("super-admin", ToolRole::SuperAdmin),
        ] {
            let mut body = serde_json::to_value(tool_def()).unwrap();
            body["role"] = json!(wire);
            assert_eq!(serde_json::from_value::<ToolDef>(body).unwrap().role, role);
            assert_eq!(role.as_str(), wire);
        }
        for bad in ["", "wizard", "Admin", "user", "member", "read-only"] {
            let mut body = serde_json::to_value(tool_def()).unwrap();
            body["role"] = json!(bad);
            let err = serde_json::from_value::<ToolDef>(body).unwrap_err();
            assert!(err.to_string().contains("unknown variant"), "{bad}: {err}");
        }
        let mut body = serde_json::to_value(tool_def()).unwrap();
        body["id"] = json!("");
        assert!(serde_json::from_value::<ToolDef>(body).is_err());
    }

    #[test]
    fn backend_def_missing_field_is_refused() {
        let full = serde_json::to_value(BackendDef::default()).unwrap();
        serde_json::from_value::<BackendDef>(full.clone()).unwrap();
        for field in [
            "domain",
            "capabilities",
            "default_source_port",
            "backup_exclude",
        ] {
            let mut body = full.clone();
            body.as_object_mut().unwrap().remove(field);
            let err = serde_json::from_value::<BackendDef>(body).unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
    }

    #[test]
    fn http_response_body_serializes_base64() {
        let resp = HttpResponse {
            status: 200,
            headers: vec![],
            body: b"hello".to_vec(),
        };
        assert_eq!(
            serde_json::to_value(&resp).unwrap()["body"],
            json!("aGVsbG8=")
        );
    }

    #[test]
    fn http_response_body_is_base64_only() {
        let b64: HttpResponse =
            serde_json::from_value(json!({"status": 200, "headers": [], "body": "aGVsbG8="}))
                .unwrap();
        assert_eq!(b64.body, b"hello");
        for bad in [
            json!({"status": 200, "body": "a"}),
            json!({"status": 200, "body": [104, 105]}),
            json!({"status": 204, "headers": []}),
        ] {
            assert!(
                serde_json::from_value::<HttpResponse>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    fn request() -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            url: "https://x/".into(),
            headers: vec![("a".into(), "b".into())],
            body: vec![1, 2, 255],
            timeout_ms: Some(5),
            insecure: false,
            max_body_bytes: Some(9),
            follow_redirects: true,
            connect_timeout_ms: None,
            retry: None,
            pin_sha256: None,
        }
    }

    #[test]
    fn base64_decoder_rejects_malformed_and_round_trips_all_bytes() {
        for bad in ["a", "ab=c", "a===", "ab!d", "=abc", "\u{e9}ab"] {
            assert!(
                serde_json::from_value::<HttpResponse>(json!({"status": 200, "body": bad}))
                    .is_err(),
                "{bad}"
            );
        }
        let all: Vec<u8> = (0..=255).collect();
        for n in 0..4 {
            let resp = HttpResponse {
                status: 200,
                headers: vec![],
                body: all[n..].to_vec(),
            };
            let back: HttpResponse =
                serde_json::from_value(serde_json::to_value(&resp).unwrap()).unwrap();
            assert_eq!(back.body, resp.body);
        }
    }

    #[test]
    fn http_request_body_is_base64_only() {
        let wire = serde_json::to_value(request()).unwrap();
        assert_eq!(wire["body"], json!("AQL/"));
        let back: HttpRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(back.body, vec![1, 2, 255]);
        let mut array = wire;
        array["body"] = json!([1, 2, 255]);
        assert!(serde_json::from_value::<HttpRequest>(array).is_err());
    }

    #[test]
    fn http_request_sends_every_field_and_refuses_a_missing_one() {
        let wire = serde_json::to_value(HttpRequest {
            follow_redirects: false,
            pin_sha256: Some("ab".repeat(32)),
            ..request()
        })
        .unwrap();
        assert_eq!(wire["follow_redirects"], json!(false));
        assert_eq!(wire["retry"], serde_json::Value::Null);
        let back: HttpRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(!back.follow_redirects);
        assert_eq!(back.pin_sha256, Some("ab".repeat(32)));
        for field in [
            "body",
            "headers",
            "follow_redirects",
            "timeout_ms",
            "pin_sha256",
        ] {
            let mut partial = wire.clone();
            partial.as_object_mut().unwrap().remove(field);
            let err = serde_json::from_value::<HttpRequest>(partial).unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
    }

    #[test]
    fn schema_decl_namespace_must_be_non_empty() {
        let ok: SchemaDecl =
            serde_json::from_value(json!({"namespace": "p", "tables": []})).unwrap();
        assert_eq!(ok.namespace, "p");
        for bad in [
            json!({"namespace": "", "tables": []}),
            json!({"tables": []}),
        ] {
            assert!(
                serde_json::from_value::<SchemaDecl>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn secret_reply_requires_found() {
        assert!(serde_json::from_value::<SecretReply>(json!({"value": null})).is_err());
        let reply: SecretReply =
            serde_json::from_value(json!({"value": null, "found": false})).unwrap();
        assert!(!reply.found);
    }

    #[test]
    fn response_keeps_repeated_set_cookie_headers() {
        let resp: HttpResponse = serde_json::from_value(json!({
            "status": 302,
            "headers": [["location", "/"], ["set-cookie", "a=1"], ["set-cookie", "b=2"]],
            "body": ""
        }))
        .unwrap();
        assert_eq!(resp.headers.len(), 3);
        let wire = serde_json::to_value(&resp).unwrap();
        assert_eq!(wire["headers"][2], json!(["set-cookie", "b=2"]));
        let back: HttpResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(back.headers, resp.headers);
    }

    #[test]
    fn ws_open_requires_every_field() {
        assert!(serde_json::from_value::<WsOpen>(json!({"url": "wss://h/ws"})).is_err());
        let open: WsOpen = serde_json::from_value(json!({
            "url": "wss://h/ws", "headers": [], "insecure": false,
            "timeout_ms": null, "max_message_bytes": null
        }))
        .unwrap();
        assert_eq!(open.timeout_ms, None);
    }

    #[test]
    fn ws_chunk_wire_shape() {
        assert_eq!(
            serde_json::to_value(WsChunk::Open { session: 7 }).unwrap(),
            json!({"t": "open", "session": 7})
        );
        assert_eq!(
            serde_json::to_value(WsChunk::Text { text: "hi".into() }).unwrap(),
            json!({"t": "text", "text": "hi"})
        );
        assert_eq!(
            serde_json::to_value(WsChunk::Binary {
                bytes: b"hello".to_vec()
            })
            .unwrap(),
            json!({"t": "binary", "bytes": "aGVsbG8="})
        );
    }

    #[test]
    fn ws_send_wire_shape() {
        let text = WsSend {
            session: 1,
            payload: WsPayload::Text("ping".into()),
        };
        assert_eq!(
            serde_json::to_value(&text).unwrap(),
            json!({"session": 1, "text": "ping"})
        );
        let bin = WsSend {
            session: 2,
            payload: WsPayload::Binary(vec![0, 255]),
        };
        let v = serde_json::to_value(&bin).unwrap();
        assert_eq!(v, json!({"session": 2, "binary": "AP8="}));
        assert_eq!(serde_json::from_value::<WsSend>(v).unwrap(), bin);
    }

    #[test]
    fn ws_close_and_recv_require_their_nullable_fields() {
        assert!(serde_json::from_value::<WsClose>(json!({"session": 3})).is_err());
        assert!(serde_json::from_value::<WsRecv>(json!({"session": 3})).is_err());
        let close: WsClose = serde_json::from_value(json!({"session": 3, "code": null})).unwrap();
        assert_eq!(close.code, None);
        let recv: WsRecv =
            serde_json::from_value(json!({"session": 3, "timeout_ms": null})).unwrap();
        assert_eq!(recv.timeout_ms, None);
    }

    #[test]
    fn base64_round_trips_every_padding_length() {
        for len in 0..=8u8 {
            let bytes: Vec<u8> = (0..len).map(|i| i.wrapping_mul(97)).collect();
            let chunk = WsChunk::Binary { bytes };
            let back: WsChunk =
                serde_json::from_value(serde_json::to_value(&chunk).unwrap()).unwrap();
            assert_eq!(back, chunk);
        }
    }

    #[test]
    fn base64_rejects_garbage() {
        for bad in ["abc", "a!==", "a==="] {
            assert!(
                serde_json::from_value::<WsChunk>(json!({"t": "binary", "bytes": bad})).is_err(),
                "{bad}"
            );
        }
    }
}
