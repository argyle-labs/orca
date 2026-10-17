#![allow(clippy::disallowed_types)]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugin_apply::{PluginApplyRequest, TrustStore};

pub const APPROVER_KEY_DIR: &str = "/etc/orca/approver-keys";

#[cfg(target_os = "linux")]
const NONCE_DIR: &str = "/run/orca/plugin-grants";
#[cfg(target_os = "linux")]
const NONCE_ANCHOR: &str = "/run";
#[cfg(not(target_os = "linux"))]
const NONCE_DIR: &str = "/var/run/orca/plugin-grants";
#[cfg(not(target_os = "linux"))]
const NONCE_ANCHOR: &str = "/var/run/orca";

pub const MAX_ONCE_SECS: u64 = 300;
pub const MAX_WINDOW_SECS: u64 = 900;
pub const CLOCK_SKEW_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    Once,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GrantClaims {
    pub plugin: String,
    pub op: String,
    #[serde(default)]
    pub args_sha256: Option<String>,
    pub host: String,
    pub issued_at: u64,
    pub not_after: u64,
    pub nonce: String,
    pub scope: GrantScope,
    pub approver: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedGrant {
    pub claims: String,
    pub signature: String,
}

pub trait Approver {
    fn approve(&self, claims: &GrantClaims) -> Result<SignedGrant>;
}

pub fn args_digest(payload: Option<&Value>) -> String {
    let bytes = serde_json::to_vec(payload.unwrap_or(&Value::Null)).unwrap_or_default();
    utils::hash::sha256_hex(&bytes)
}

pub fn host_id() -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        let id = std::fs::read_to_string("/etc/machine-id").context("read /etc/machine-id")?;
        let id = id.trim().to_string();
        ensure!(!id.is_empty(), "/etc/machine-id is empty");
        Ok(id)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut buf = [0u8; 256];
        // SAFETY: buf is valid for buf.len() bytes.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        ensure!(rc == 0, "gethostname failed");
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct GrantGate {
    pub approvers: TrustStore,
    pub nonces: TrustStore,
    pub host: String,
}

impl GrantGate {
    pub fn system() -> Result<Self> {
        Ok(Self {
            approvers: TrustStore {
                dir: PathBuf::from(APPROVER_KEY_DIR),
                anchor: PathBuf::from("/etc"),
                owner_uid: 0,
            },
            nonces: TrustStore {
                dir: PathBuf::from(NONCE_DIR),
                anchor: PathBuf::from(NONCE_ANCHOR),
                owner_uid: 0,
            },
            host: host_id()?,
        })
    }

    pub fn check_audited(
        &self,
        req: &PluginApplyRequest,
        caller_uid: u32,
        now: u64,
    ) -> Result<GrantClaims> {
        let out = self.check(req, now);
        match &out {
            Ok(c) => tracing::info!(
                target: "audit",
                plugin = %req.plugin,
                op = %req.op,
                caller_uid,
                host = %self.host,
                approver = %c.approver,
                nonce = %c.nonce,
                scope = ?c.scope,
                not_after = c.not_after,
                result = "granted",
                "plugin-apply grant check"
            ),
            Err(e) => tracing::warn!(
                target: "audit",
                plugin = %req.plugin,
                op = %req.op,
                caller_uid,
                host = %self.host,
                result = "refused",
                error = %format!("{e:#}"),
                "plugin-apply grant check"
            ),
        }
        out
    }

    pub fn check(&self, req: &PluginApplyRequest, now: u64) -> Result<GrantClaims> {
        let grant = req.grant.as_ref().with_context(|| {
            format!(
                "plugin '{}' op '{}' has no approval grant; privileged ops need an approved grant",
                req.plugin, req.op
            )
        })?;
        let claims: GrantClaims =
            serde_json::from_str(&grant.claims).context("malformed grant claims")?;
        let key = self
            .approver_keys()?
            .into_iter()
            .find(|(name, _)| *name == claims.approver)
            .map(|(_, k)| k)
            .with_context(|| format!("approver '{}' is not enrolled", claims.approver))?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(grant.signature.trim())
            .context("grant signature is not base64")?;
        let sig =
            ed25519_dalek::Signature::from_slice(&raw).context("malformed grant signature")?;
        key.verify_strict(grant.claims.as_bytes(), &sig)
            .context("grant signature does not verify")?;

        ensure!(
            claims.plugin == req.plugin && claims.op == req.op,
            "grant is for {} {}, not {} {}",
            claims.plugin,
            claims.op,
            req.plugin,
            req.op
        );
        ensure!(
            claims.host == self.host,
            "grant is for host '{}', not this host",
            claims.host
        );
        match (&claims.args_sha256, claims.scope) {
            (Some(d), _) => ensure!(
                d.eq_ignore_ascii_case(&args_digest(req.payload.as_ref())),
                "grant does not cover these op arguments"
            ),
            (None, GrantScope::Window) => {}
            (None, GrantScope::Once) => bail!("a once grant must bind the op arguments"),
        }
        let max = match claims.scope {
            GrantScope::Once => MAX_ONCE_SECS,
            GrantScope::Window => MAX_WINDOW_SECS,
        };
        ensure!(
            claims.not_after > claims.issued_at && claims.not_after - claims.issued_at <= max,
            "grant lifetime exceeds {max}s"
        );
        ensure!(
            claims.issued_at <= now + CLOCK_SKEW_SECS,
            "grant is issued in the future"
        );
        ensure!(now < claims.not_after, "grant has expired");
        if claims.scope == GrantScope::Once {
            self.consume(&claims.nonce, claims.not_after, now)?;
        }
        Ok(claims)
    }

    fn approver_keys(&self) -> Result<Vec<(String, ed25519_dalek::VerifyingKey)>> {
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        ensure!(
            self.approvers.dir.exists(),
            "no approver keys are enrolled at {}",
            self.approvers.dir.display()
        );
        let dir = self.approvers.check_dirs()?;
        let mut keys = Vec::new();
        for entry in std::fs::read_dir(&dir).with_context(|| format!("list {}", dir.display()))? {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".pub")) else {
                continue;
            };
            if crate::plugin_apply::validate_plugin_name(name).is_err() {
                continue;
            }
            let path = entry.path();
            let f = crate::plugin_apply::open_nofollow(&path, libc::O_NONBLOCK)
                .with_context(|| format!("open {}", path.display()))?;
            let meta = f.metadata()?;
            ensure!(meta.is_file(), "{} is not a regular file", path.display());
            self.approvers.check_owner(&path, meta.uid(), meta.mode())?;
            let mut text = String::new();
            f.take(256).read_to_string(&mut text)?;
            let raw = base64::engine::general_purpose::STANDARD
                .decode(text.trim())
                .with_context(|| format!("{} is not base64", path.display()))?;
            let bytes: [u8; 32] = raw
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} is not an ed25519 key", path.display()))?;
            let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes)
                .with_context(|| format!("{} is not an ed25519 key", path.display()))?;
            keys.push((name.to_string(), key));
        }
        Ok(keys)
    }

    fn consume(&self, nonce: &str, not_after: u64, now: u64) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        ensure!(
            (16..=64).contains(&nonce.len())
                && nonce
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "malformed grant nonce"
        );
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.nonces.dir)
            .with_context(|| format!("create {}", self.nonces.dir.display()))?;
        let dir = self.nonces.check_dirs()?;
        prune(&dir, now);
        let mut f = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(nonce))
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!("grant nonce has already been used")
            }
            Err(e) => return Err(anyhow::Error::new(e).context("record grant nonce")),
        };
        f.write_all(not_after.to_string().as_bytes())?;
        Ok(())
    }
}

fn prune(dir: &Path, now: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let expired = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .is_some_and(|t| t + CLOCK_SKEW_SECS < now);
        if expired {
            _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_approver {
    use super::*;
    use ed25519_dalek::Signer;

    pub(crate) struct TestApprover {
        pub name: String,
        pub key: ed25519_dalek::SigningKey,
    }

    impl TestApprover {
        pub(crate) fn new(name: &str, seed: u8) -> Self {
            Self {
                name: name.into(),
                key: ed25519_dalek::SigningKey::from_bytes(&[seed; 32]),
            }
        }

        pub(crate) fn enroll(&self, store: &TrustStore) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(&store.dir).unwrap();
            std::fs::set_permissions(&store.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = store.dir.join(format!("{}.pub", self.name));
            let b64 = base64::engine::general_purpose::STANDARD
                .encode(self.key.verifying_key().to_bytes());
            std::fs::write(&path, b64).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        pub(crate) fn claims(
            &self,
            req: &PluginApplyRequest,
            host: &str,
            nonce: &str,
        ) -> GrantClaims {
            let now = now_secs();
            GrantClaims {
                plugin: req.plugin.clone(),
                op: req.op.clone(),
                args_sha256: Some(args_digest(req.payload.as_ref())),
                host: host.into(),
                issued_at: now,
                not_after: now + 60,
                nonce: nonce.into(),
                scope: GrantScope::Once,
                approver: self.name.clone(),
            }
        }
    }

    impl Approver for TestApprover {
        fn approve(&self, claims: &GrantClaims) -> Result<SignedGrant> {
            let claims = serde_json::to_string(claims)?;
            let sig = self.key.sign(claims.as_bytes());
            Ok(SignedGrant {
                claims,
                signature: base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_approver::TestApprover;
    use super::*;

    fn me() -> u32 {
        unsafe { libc::geteuid() }
    }

    fn gate(home: &Path) -> GrantGate {
        let store = |d: &str| TrustStore {
            dir: home.join(d),
            anchor: home.to_path_buf(),
            owner_uid: me(),
        };
        GrantGate {
            approvers: store("approvers"),
            nonces: store("nonces"),
            host: "host-a".into(),
        }
    }

    fn req(payload: Option<Value>) -> PluginApplyRequest {
        PluginApplyRequest {
            plugin: "docker".into(),
            op: "daemon_config".into(),
            payload,
            grant: None,
        }
    }

    fn setup() -> (tempfile::TempDir, GrantGate, TestApprover) {
        let home = tempfile::tempdir().unwrap();
        let g = gate(home.path());
        let a = TestApprover::new("passkey", 9);
        a.enroll(&g.approvers);
        (home, g, a)
    }

    fn signed(
        a: &TestApprover,
        r: &PluginApplyRequest,
        edit: impl FnOnce(&mut GrantClaims),
    ) -> PluginApplyRequest {
        let mut c = a.claims(r, "host-a", "nonce-0123456789abcdef");
        edit(&mut c);
        let mut r = r.clone();
        r.grant = Some(a.approve(&c).unwrap());
        r
    }

    fn refused(g: &GrantGate, r: &PluginApplyRequest, needle: &str) {
        let err = g.check(r, now_secs()).unwrap_err();
        assert!(format!("{err:#}").contains(needle), "{err:#}");
    }

    #[test]
    fn a_request_without_a_grant_fails_closed() {
        let (_h, g, _a) = setup();
        refused(&g, &req(None), "no approval grant");
    }

    #[test]
    fn no_enrolled_approver_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        let g = gate(home.path());
        let a = TestApprover::new("passkey", 9);
        refused(&g, &signed(&a, &req(None), |_| {}), "no approver keys");
    }

    #[test]
    fn a_valid_once_grant_passes_once() {
        let (_h, g, a) = setup();
        let r = signed(&a, &req(Some(serde_json::json!({"k": 1}))), |_| {});
        let c = g.check_audited(&r, me(), now_secs()).unwrap();
        assert_eq!(c.scope, GrantScope::Once);
        refused(&g, &r, "already been used");
    }

    #[test]
    fn a_grant_signed_by_an_unenrolled_key_is_refused() {
        let (_h, g, _a) = setup();
        let forger = TestApprover::new("passkey", 3);
        refused(&g, &signed(&forger, &req(None), |_| {}), "does not verify");
        let stranger = TestApprover::new("stranger", 3);
        refused(&g, &signed(&stranger, &req(None), |_| {}), "not enrolled");
    }

    #[test]
    fn edited_claims_break_the_signature() {
        let (_h, g, a) = setup();
        let mut r = signed(&a, &req(None), |_| {});
        let grant = r.grant.as_mut().unwrap();
        grant.claims = grant
            .claims
            .replace("daemon_config", "daemon_config_update");
        r.op = "daemon_config_update".into();
        refused(&g, &r, "does not verify");
    }

    #[test]
    fn a_grant_is_bound_to_plugin_op_args_and_host() {
        let (_h, g, a) = setup();
        let base = req(Some(serde_json::json!({"k": 1})));
        let mut other_op = signed(&a, &base, |_| {});
        other_op.op = "daemon_config_update".into();
        refused(&g, &other_op, "grant is for");
        let mut other_args = signed(&a, &base, |_| {});
        other_args.payload = Some(serde_json::json!({"k": 2}));
        refused(&g, &other_args, "arguments");
        refused(&g, &signed(&a, &base, |c| c.host = "host-b".into()), "host");
        refused(
            &g,
            &signed(&a, &base, |c| c.args_sha256 = None),
            "must bind",
        );
    }

    #[test]
    fn expired_future_and_overlong_grants_are_refused() {
        let (_h, g, a) = setup();
        let now = now_secs();
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                c.issued_at = now - 120;
                c.not_after = now - 60;
            }),
            "expired",
        );
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                c.issued_at = now + 600;
                c.not_after = now + 660;
            }),
            "future",
        );
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                c.not_after = c.issued_at + MAX_ONCE_SECS + 1
            }),
            "lifetime",
        );
    }

    #[test]
    fn a_window_grant_preapproves_one_op_for_its_window() {
        let (_h, g, a) = setup();
        let r = signed(&a, &req(None), |c| {
            c.scope = GrantScope::Window;
            c.args_sha256 = None;
            c.not_after = c.issued_at + MAX_WINDOW_SECS;
        });
        g.check(&r, now_secs()).unwrap();
        let mut again = r.clone();
        again.payload = Some(serde_json::json!({"any": true}));
        g.check(&again, now_secs()).unwrap();
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                c.scope = GrantScope::Window;
                c.not_after = c.issued_at + MAX_WINDOW_SECS + 1;
            }),
            "lifetime",
        );
    }

    #[test]
    fn a_writable_approver_dir_or_key_is_not_trusted() {
        use std::os::unix::fs::PermissionsExt;
        let (_h, g, a) = setup();
        let set =
            |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        set(&g.approvers.dir, 0o777);
        refused(&g, &signed(&a, &req(None), |_| {}), "group/world-writable");
        set(&g.approvers.dir, 0o755);
        let key = g.approvers.dir.join("passkey.pub");
        set(&key, 0o666);
        refused(&g, &signed(&a, &req(None), |_| {}), "group/world-writable");
    }

    #[test]
    fn expired_nonces_are_pruned() {
        let (_h, g, a) = setup();
        let r = signed(&a, &req(None), |_| {});
        g.check(&r, now_secs()).unwrap();
        let used = g.nonces.dir.join("nonce-0123456789abcdef");
        assert!(used.exists());
        g.consume("another-nonce-0123456", now_secs() + 60, now_secs() + 3600)
            .unwrap();
        assert!(!used.exists());
    }
}
