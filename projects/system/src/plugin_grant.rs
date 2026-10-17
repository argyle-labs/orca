use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::plugin_apply::{PluginApplyRequest, TrustStore};

pub const APPROVER_KEY_DIR: &str = "/etc/orca/approver-keys";

#[cfg(target_os = "linux")]
const NONCE_DIR: &str = "/var/lib/orca/plugin-grants";
#[cfg(target_os = "linux")]
const NONCE_ANCHOR: &str = "/var/lib";
#[cfg(not(target_os = "linux"))]
const NONCE_DIR: &str = "/var/db/orca/plugin-grants";
#[cfg(not(target_os = "linux"))]
const NONCE_ANCHOR: &str = "/var/db";

pub const MAX_ONCE_SECS: u64 = 300;
pub const MAX_WINDOW_SECS: u64 = 900;
pub const MAX_WINDOW_USES: u32 = 50;
pub const CLOCK_SKEW_SECS: u64 = 30;
pub const NONCE_RETENTION_SECS: u64 = 24 * 60 * 60;

const TEMPLATE_MACHINE_IDS: &[&str] = &[
    "00000000000000000000000000000000",
    "b08dfa6083e7567a1921a715000001fb",
];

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
    pub args_sha256: String,
    pub binary_sha256: String,
    pub host: String,
    pub issued_at: u64,
    pub not_after: u64,
    pub nonce: String,
    pub scope: GrantScope,
    pub max_uses: u32,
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

pub fn args_digest(payload: Option<&RawValue>) -> String {
    utils::hash::sha256_hex(payload.map_or("null", RawValue::get).as_bytes())
}

pub fn parse_machine_id(text: &str) -> Result<String> {
    let id = text.trim().to_ascii_lowercase();
    ensure!(
        id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()),
        "machine-id {id:?} is not 32 hex digits"
    );
    ensure!(
        !TEMPLATE_MACHINE_IDS.contains(&id.as_str()),
        "machine-id {id} is a known template id; regenerate it"
    );
    Ok(id)
}

pub fn machine_id_from(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_machine_id(&text).with_context(|| format!("{}", path.display()))
}

pub fn host_id() -> Result<String> {
    if cfg!(target_os = "linux") {
        machine_id_from(Path::new("/etc/machine-id"))
    } else {
        bail!("plugin-apply grants need /etc/machine-id, which this OS does not provide")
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

struct EnrolledKey {
    name: String,
    kind: crate::approver_keys::KeyKind,
    key: Vec<u8>,
    plugins: Option<Vec<String>>,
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
                max_uses = c.max_uses,
                binary_sha256 = %c.binary_sha256,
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
                error = ?format!("{e:#}"),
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
        let approver = self
            .approver_keys()?
            .into_iter()
            .find(|a| a.name == claims.approver)
            .context("grant approver is not enrolled")?;
        ensure!(
            approver.kind == crate::approver_keys::KeyKind::Ed25519,
            "approver '{}' is a {} key; webauthn assertions are not accepted yet",
            approver.name,
            approver.kind.as_str()
        );
        let bytes: [u8; 32] = approver
            .key
            .as_slice()
            .try_into()
            .context("approver key is not an ed25519 key")?;
        let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes)
            .context("approver key is not an ed25519 key")?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(grant.signature.trim())
            .context("grant signature is not base64")?;
        let sig =
            ed25519_dalek::Signature::from_slice(&raw).context("malformed grant signature")?;
        key.verify_strict(grant.claims.as_bytes(), &sig)
            .context("grant signature does not verify")?;

        if let Some(plugins) = &approver.plugins {
            ensure!(
                plugins.contains(&req.plugin),
                "approver '{}' may not grant plugin '{}'",
                approver.name,
                req.plugin
            );
        }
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
            "grant is for another host, not this one"
        );
        ensure!(
            claims
                .args_sha256
                .eq_ignore_ascii_case(&args_digest(req.payload.as_deref())),
            "grant does not cover these op arguments"
        );
        ensure!(
            is_sha256(&claims.binary_sha256),
            "grant binary_sha256 is not a sha256"
        );
        let (max_life, max_uses) = match claims.scope {
            GrantScope::Once => (MAX_ONCE_SECS, 1),
            GrantScope::Window => (MAX_WINDOW_SECS, MAX_WINDOW_USES),
        };
        ensure!(
            (1..=max_uses).contains(&claims.max_uses),
            "grant max_uses must be 1..={max_uses}"
        );
        ensure!(
            claims.not_after > claims.issued_at && claims.not_after - claims.issued_at <= max_life,
            "grant lifetime exceeds {max_life}s"
        );
        ensure!(
            claims.issued_at <= now + CLOCK_SKEW_SECS,
            "grant is issued in the future"
        );
        ensure!(now < claims.not_after, "grant has expired");
        self.consume(&claims.nonce, claims.max_uses, claims.not_after, now)?;
        Ok(claims)
    }

    fn approver_keys(&self) -> Result<Vec<EnrolledKey>> {
        ensure!(
            self.approvers.dir.exists(),
            "no approver keys are enrolled at {}",
            self.approvers.dir.display()
        );
        let dir = self.approvers.check_dirs()?;
        let mut keys = Vec::new();
        for entry in std::fs::read_dir(&dir).with_context(|| format!("list {}", dir.display()))? {
            let file = entry?.file_name();
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".pub")) else {
                continue;
            };
            if crate::plugin_apply::validate_plugin_name(name).is_err() {
                continue;
            }
            let text = self
                .read_private(&dir.join(format!("{name}.pub")))?
                .context("approver key vanished")?;
            let parsed = crate::approver_keys::ApproverKey::parse(&text)
                .with_context(|| format!("approver key '{name}'"))?;
            let plugins = self
                .read_private(&dir.join(format!("{name}.scope")))?
                .map(|t| {
                    t.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                });
            keys.push(EnrolledKey {
                name: name.to_string(),
                kind: parsed.kind,
                key: parsed.key,
                plugins,
            });
        }
        Ok(keys)
    }

    fn read_private(&self, path: &Path) -> Result<Option<String>> {
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        let f = match crate::plugin_apply::open_nofollow(path, libc::O_NONBLOCK) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!("open {}", path.display())));
            }
        };
        let meta = f.metadata()?;
        ensure!(meta.is_file(), "{} is not a regular file", path.display());
        self.approvers.check_owner(path, meta.uid(), meta.mode())?;
        let mut text = String::new();
        f.take(64 * 1024).read_to_string(&mut text)?;
        Ok(Some(text))
    }

    fn consume(&self, nonce: &str, max_uses: u32, not_after: u64, now: u64) -> Result<()> {
        use std::io::{Read, Seek, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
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
        let path = dir.join(nonce);
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .context("open grant nonce")?;
        let meta = f.metadata()?;
        ensure!(meta.is_file(), "{} is not a regular file", path.display());
        self.nonces.check_owner(&path, meta.uid(), meta.mode())?;
        // SAFETY: the fd is open for the lifetime of `f`.
        let locked = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0;
        ensure!(locked, "lock grant nonce");
        let mut text = String::new();
        f.read_to_string(&mut text)?;
        let used: u32 = text
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        ensure!(
            used < max_uses,
            "grant has already been used ({used} of {max_uses})"
        );
        f.set_len(0)?;
        f.rewind()?;
        f.write_all(format!("{} {not_after}\n", used + 1).as_bytes())?;
        f.sync_all()?;
        Ok(())
    }
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn prune(dir: &Path, now: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let expired = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| t.split_whitespace().nth(1)?.parse::<u64>().ok())
            .is_some_and(|t| t.saturating_add(NONCE_RETENTION_SECS) < now);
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
            std::fs::write(&path, format!("ed25519 {b64}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        pub(crate) fn claims(
            &self,
            req: &PluginApplyRequest,
            host: &str,
            nonce: &str,
            binary_sha256: &str,
        ) -> GrantClaims {
            let now = now_secs();
            GrantClaims {
                plugin: req.plugin.clone(),
                op: req.op.clone(),
                args_sha256: args_digest(req.payload.as_deref()),
                binary_sha256: binary_sha256.into(),
                host: host.into(),
                issued_at: now,
                not_after: now + 60,
                nonce: nonce.into(),
                scope: GrantScope::Once,
                max_uses: 1,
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

    const BIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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

    fn raw(text: &str) -> Option<Box<RawValue>> {
        Some(RawValue::from_string(text.into()).unwrap())
    }

    fn req(payload: Option<Box<RawValue>>) -> PluginApplyRequest {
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
        let mut c = a.claims(r, "host-a", "nonce-0123456789abcdef", BIN);
        edit(&mut c);
        let mut r = r.clone();
        r.grant = Some(a.approve(&c).unwrap());
        r
    }

    fn refused(g: &GrantGate, r: &PluginApplyRequest, needle: &str) {
        let err = g.check(r, now_secs()).unwrap_err();
        assert!(format!("{err:#}").contains(needle), "{err:#}");
    }

    fn window(c: &mut GrantClaims, uses: u32) {
        c.scope = GrantScope::Window;
        c.max_uses = uses;
        c.not_after = c.issued_at + MAX_WINDOW_SECS;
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
        let r = signed(&a, &req(raw(r#"{"k":1}"#)), |_| {});
        let c = g.check_audited(&r, me(), now_secs()).unwrap();
        assert_eq!(c.scope, GrantScope::Once);
        refused(&g, &r, "already been used");
    }

    #[test]
    fn a_once_grant_cannot_claim_more_uses() {
        let (_h, g, a) = setup();
        refused(&g, &signed(&a, &req(None), |c| c.max_uses = 2), "max_uses");
    }

    #[test]
    fn a_window_grant_allows_exactly_its_max_uses() {
        let (_h, g, a) = setup();
        let r = signed(&a, &req(raw(r#"{"k":1}"#)), |c| window(c, 2));
        g.check(&r, now_secs()).unwrap();
        g.check(&r, now_secs()).unwrap();
        refused(&g, &r, "already been used (2 of 2)");
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                window(c, MAX_WINDOW_USES + 1);
                c.nonce = "nonce-other-0123456789".into();
            }),
            "max_uses",
        );
        refused(
            &g,
            &signed(&a, &req(None), |c| {
                window(c, 1);
                c.not_after = c.issued_at + MAX_WINDOW_SECS + 1;
                c.nonce = "nonce-other-9876543210".into();
            }),
            "lifetime",
        );
    }

    #[test]
    fn a_window_grant_is_bound_to_its_arguments() {
        let (_h, g, a) = setup();
        let mut r = signed(&a, &req(raw(r#"{"k":1}"#)), |c| window(c, 5));
        r.payload = raw(r#"{"k":2}"#);
        refused(&g, &r, "arguments");
    }

    #[test]
    fn the_args_digest_covers_the_exact_bytes_the_approver_saw() {
        assert_ne!(
            args_digest(raw(r#"{"b":1,"a":2}"#).as_deref()),
            args_digest(raw(r#"{"a":2,"b":1}"#).as_deref())
        );
        assert_eq!(args_digest(None), utils::hash::sha256_hex(b"null"));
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
    fn a_webauthn_approver_is_refused_until_assertions_are_supported() {
        let (_h, g, a) = setup();
        let id = base64::engine::general_purpose::STANDARD.encode(b"cred");
        let key =
            base64::engine::general_purpose::STANDARD.encode(a.key.verifying_key().to_bytes());
        std::fs::write(
            g.approvers.dir.join("passkey.pub"),
            format!("webauthn-ed25519 {key} {id}\n"),
        )
        .unwrap();
        refused(&g, &signed(&a, &req(None), |_| {}), "webauthn assertions");
    }

    #[test]
    fn a_wrong_length_signature_is_refused() {
        let (_h, g, a) = setup();
        let mut r = signed(&a, &req(None), |_| {});
        r.grant.as_mut().unwrap().signature =
            base64::engine::general_purpose::STANDARD.encode([0u8; 63]);
        refused(&g, &r, "malformed grant signature");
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
        let base = req(raw(r#"{"k":1}"#));
        let mut other_op = signed(&a, &base, |_| {});
        other_op.op = "daemon_config_update".into();
        refused(&g, &other_op, "grant is for");
        let mut other_args = signed(&a, &base, |_| {});
        other_args.payload = raw(r#"{"k":2}"#);
        refused(&g, &other_args, "arguments");
        refused(&g, &signed(&a, &base, |c| c.host = "host-b".into()), "host");
        refused(
            &g,
            &signed(&a, &base, |c| c.binary_sha256 = "x".into()),
            "binary_sha256",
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
    fn a_scope_file_limits_an_approvers_plugins() {
        use std::os::unix::fs::PermissionsExt;
        let (_h, g, a) = setup();
        let scope = g.approvers.dir.join("passkey.scope");
        std::fs::write(&scope, "proxmox\nunraid\n").unwrap();
        std::fs::set_permissions(&scope, std::fs::Permissions::from_mode(0o644)).unwrap();
        refused(
            &g,
            &signed(&a, &req(None), |_| {}),
            "may not grant plugin 'docker'",
        );
        std::fs::write(&scope, "docker\n").unwrap();
        g.check(&signed(&a, &req(None), |_| {}), now_secs())
            .unwrap();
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
    fn a_symlinked_approver_key_is_refused() {
        let (h, g, a) = setup();
        let key = g.approvers.dir.join("passkey.pub");
        let elsewhere = h.path().join("planted.pub");
        std::fs::rename(&key, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &key).unwrap();
        assert!(
            g.check(&signed(&a, &req(None), |_| {}), now_secs())
                .is_err()
        );
    }

    #[test]
    fn a_symlinked_or_foreign_nonce_dir_is_refused() {
        let (h, g, a) = setup();
        let real = h.path().join("real-nonces");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &g.nonces.dir).unwrap();
        refused(&g, &signed(&a, &req(None), |_| {}), "not a directory");
        std::fs::remove_file(&g.nonces.dir).unwrap();
        let foreign = GrantGate {
            nonces: TrustStore {
                owner_uid: me().wrapping_add(1),
                ..g.nonces.clone()
            },
            ..g.clone()
        };
        refused(
            &foreign,
            &signed(&a, &req(None), |_| {}),
            "refusing to trust",
        );
    }

    #[test]
    fn concurrent_consumes_of_one_nonce_never_exceed_max_uses() {
        let (_h, g, _a) = setup();
        for max in [1u32, 3] {
            let nonce = format!("concurrent-nonce-{max:04}");
            let ok = std::thread::scope(|s| {
                (0..16)
                    .map(|_| {
                        s.spawn(|| g.consume(&nonce, max, now_secs() + 60, now_secs()).is_ok())
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|h| h.join().unwrap())
                    .filter(|ok| *ok)
                    .count()
            });
            assert_eq!(ok, max as usize);
        }
    }

    #[test]
    fn nonces_are_pruned_only_well_after_expiry() {
        let (_h, g, a) = setup();
        g.check(&signed(&a, &req(None), |_| {}), now_secs())
            .unwrap();
        let used = g.nonces.dir.join("nonce-0123456789abcdef");
        let now = now_secs();
        g.consume(
            "another-nonce-0123456",
            1,
            now + 60,
            now + MAX_WINDOW_SECS * 4,
        )
        .unwrap();
        assert!(used.exists());
        g.consume(
            "third-nonce-012345678",
            1,
            now + 60,
            now + NONCE_RETENTION_SECS + 3600,
        )
        .unwrap();
        assert!(!used.exists());
    }

    #[test]
    fn missing_empty_or_template_machine_ids_are_refused() {
        let home = tempfile::tempdir().unwrap();
        assert!(machine_id_from(&home.path().join("machine-id")).is_err());
        for bad in [
            "",
            "\n",
            "uninitialized\n",
            "b08dfa6083e7567a1921a715000001fb\n",
            "00000000000000000000000000000000",
        ] {
            assert!(parse_machine_id(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_machine_id("4C4C4544004B3910805AB4C04F4E3732\n").unwrap(),
            "4c4c4544004b3910805ab4c04f4e3732"
        );
    }
}
