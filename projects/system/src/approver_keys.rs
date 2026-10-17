use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;

use crate::plugin_apply::validate_plugin_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum KeyKind {
    Ed25519,
    WebauthnEs256,
    WebauthnEd25519,
}

impl KeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::WebauthnEs256 => "webauthn-es256",
            Self::WebauthnEd25519 => "webauthn-ed25519",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "ed25519" => Self::Ed25519,
            "webauthn-es256" => Self::WebauthnEs256,
            "webauthn-ed25519" => Self::WebauthnEd25519,
            other => bail!("unknown approver key type {other:?}"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproverKey {
    pub kind: KeyKind,
    pub key: Vec<u8>,
    pub credential_id: Option<Vec<u8>>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

impl ApproverKey {
    pub fn new(kind: KeyKind, key_b64: &str, credential_id_b64: Option<&str>) -> Result<Self> {
        let key = b64()
            .decode(key_b64.trim())
            .context("approver key is not base64")?;
        let credential_id = credential_id_b64
            .map(|c| b64().decode(c.trim()))
            .transpose()
            .context("credential id is not base64")?;
        let k = Self {
            kind,
            key,
            credential_id,
        };
        k.validate()?;
        Ok(k)
    }

    fn validate(&self) -> Result<()> {
        match self.kind {
            KeyKind::Ed25519 | KeyKind::WebauthnEd25519 => {
                let bytes: [u8; 32] = self
                    .key
                    .as_slice()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("an ed25519 key is 32 bytes"))?;
                ed25519_dalek::VerifyingKey::from_bytes(&bytes)
                    .context("not a valid ed25519 public key")?;
            }
            KeyKind::WebauthnEs256 => ensure!(
                self.key.len() == 65 && self.key[0] == 0x04,
                "an es256 key is a 65-byte uncompressed SEC1 point"
            ),
        }
        match (self.kind, &self.credential_id) {
            (KeyKind::Ed25519, None) => Ok(()),
            (KeyKind::Ed25519, Some(_)) => bail!("an ed25519 signer key takes no credential id"),
            (_, Some(id)) if !id.is_empty() && id.len() <= 1023 => Ok(()),
            _ => bail!("a webauthn key needs its credential id"),
        }
    }

    pub fn render(&self) -> String {
        let mut line = format!("{} {}", self.kind.as_str(), b64().encode(&self.key));
        if let Some(id) = &self.credential_id {
            line.push(' ');
            line.push_str(&b64().encode(id));
        }
        line.push('\n');
        line
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut parts = text.split_whitespace();
        let kind = KeyKind::parse(parts.next().context("empty approver key file")?)?;
        let key = parts.next().context("approver key file has no key")?;
        let id = parts.next();
        ensure!(parts.next().is_none(), "approver key file has extra fields");
        Self::new(kind, key, id)
    }
}

pub fn render_scope(plugins: &[String]) -> Result<String> {
    ensure!(!plugins.is_empty(), "a scope lists at least one plugin");
    let mut out = String::new();
    for p in plugins {
        validate_plugin_name(p)?;
        out.push_str(p);
        out.push('\n');
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    pub name: String,
    pub kind: KeyKind,
    pub scope: Option<Vec<String>>,
}

pub fn add(dir: &Path, name: &str, key: &ApproverKey, scope: Option<&[String]>) -> Result<()> {
    validate_plugin_name(name)?;
    let scope = scope.map(render_scope).transpose()?;
    ensure_dir(dir)?;
    match scope {
        Some(s) => write_atomic(&dir.join(format!("{name}.scope")), s.as_bytes())?,
        None => remove_if_present(&dir.join(format!("{name}.scope")))?,
    }
    write_atomic(&dir.join(format!("{name}.pub")), key.render().as_bytes())
}

pub fn remove(dir: &Path, name: &str) -> Result<bool> {
    validate_plugin_name(name)?;
    let had = dir.join(format!("{name}.pub")).exists();
    remove_if_present(&dir.join(format!("{name}.pub")))?;
    remove_if_present(&dir.join(format!("{name}.scope")))?;
    Ok(had)
}

pub fn list(dir: &Path) -> Result<Vec<Enrolled>> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(out);
    };
    for entry in entries {
        let file = entry?.file_name();
        let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".pub")) else {
            continue;
        };
        let key = ApproverKey::parse(&std::fs::read_to_string(dir.join(&file))?)
            .with_context(|| format!("approver '{name}'"))?;
        let scope = std::fs::read_to_string(dir.join(format!("{name}.scope")))
            .ok()
            .map(|t| {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect()
            });
        out.push(Enrolled {
            name: name.to_string(),
            kind: key.kind,
            scope,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn ensure_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(dir)
        .with_context(|| format!("create {}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("chmod {}", dir.display()))
}

fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(anyhow::Error::new(e).context(format!("remove {}", path.display())))
        }
        _ => Ok(()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let tmp = path.with_extension("incoming");
    _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)
        .with_context(|| format!("create {}", tmp.display()))?;
    f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
    f.write_all(bytes).and_then(|()| f.sync_all())?;
    std::fs::rename(&tmp, path).with_context(|| format!("install {}", path.display()))
}

#[derive(clap::Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ApproverAction {
    /// Enroll or replace an approver public key.
    Add {
        name: String,
        #[arg(long = "type", value_enum)]
        kind: KeyKind,
        /// Base64 public key: 32-byte ed25519, or a 65-byte SEC1 point for es256.
        #[arg(long)]
        key: String,
        /// Base64 WebAuthn credential id; required for webauthn keys.
        #[arg(long)]
        credential_id: Option<String>,
        /// Plugins this approver may grant; omitted means every plugin.
        #[arg(long, value_delimiter = ',')]
        scope: Option<Vec<String>>,
    },
    /// Remove an approver; grants it signed stop verifying at once.
    Remove { name: String },
    /// List enrolled approvers.
    List,
}

pub fn run(action: ApproverAction) -> Result<()> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "approver enrolment must run as root (sudo orca admin approver …); the orca user has no grant for it"
    );
    let dir = PathBuf::from(crate::plugin_grant::APPROVER_KEY_DIR);
    run_in(&dir, action)?;
    #[cfg(target_os = "linux")]
    if crate::update::is_unraid() {
        crate::sysadmin::persist_approver_keys_on_unraid(&dir)?;
    }
    Ok(())
}

fn run_in(dir: &Path, action: ApproverAction) -> Result<()> {
    match action {
        ApproverAction::Add {
            name,
            kind,
            key,
            credential_id,
            scope,
        } => {
            let k = ApproverKey::new(kind, &key, credential_id.as_deref())?;
            add(dir, &name, &k, scope.as_deref())?;
            tracing::info!(target: "audit", approver = %name, kind = kind.as_str(), scope = ?scope, "approver key enrolled");
            println!("enrolled approver {name} ({})", kind.as_str());
        }
        ApproverAction::Remove { name } => {
            let had = remove(dir, &name)?;
            tracing::info!(target: "audit", approver = %name, removed = had, "approver key removed");
            println!("{}", if had { "removed" } else { "not enrolled" });
        }
        ApproverAction::List => {
            for e in list(dir)? {
                let scope = e
                    .scope
                    .map_or_else(|| "all plugins".into(), |s| s.join(","));
                println!("{}\t{}\t{scope}", e.name, e.kind.as_str());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed() -> String {
        b64().encode(
            ed25519_dalek::SigningKey::from_bytes(&[9; 32])
                .verifying_key()
                .to_bytes(),
        )
    }

    fn es256() -> String {
        let mut p = vec![4u8];
        p.extend([1u8; 64]);
        b64().encode(p)
    }

    #[test]
    fn key_files_round_trip_for_every_type() {
        let id = b64().encode(b"cred-id");
        for k in [
            ApproverKey::new(KeyKind::Ed25519, &ed(), None).unwrap(),
            ApproverKey::new(KeyKind::WebauthnEd25519, &ed(), Some(&id)).unwrap(),
            ApproverKey::new(KeyKind::WebauthnEs256, &es256(), Some(&id)).unwrap(),
        ] {
            assert_eq!(ApproverKey::parse(&k.render()).unwrap(), k);
        }
    }

    #[test]
    fn malformed_keys_are_refused() {
        let id = b64().encode(b"cred-id");
        assert!(ApproverKey::new(KeyKind::Ed25519, "not base64!", None).is_err());
        assert!(ApproverKey::new(KeyKind::Ed25519, &b64().encode([1u8; 31]), None).is_err());
        assert!(ApproverKey::new(KeyKind::Ed25519, &ed(), Some(&id)).is_err());
        assert!(ApproverKey::new(KeyKind::WebauthnEd25519, &ed(), None).is_err());
        assert!(ApproverKey::new(KeyKind::WebauthnEs256, &ed(), Some(&id)).is_err());
        assert!(ApproverKey::parse("rsa AAAA").is_err());
        assert!(ApproverKey::parse(&format!("ed25519 {} x y", ed())).is_err());
    }

    #[test]
    fn add_list_and_remove_manage_pub_and_scope_files() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("approver-keys");
        let k = ApproverKey::new(KeyKind::Ed25519, &ed(), None).unwrap();
        add(&dir, "totp", &k, Some(&["docker".into(), "unraid".into()])).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o755);
        assert_eq!(mode(&dir.join("totp.pub")), 0o644);
        assert_eq!(
            list(&dir).unwrap(),
            [Enrolled {
                name: "totp".into(),
                kind: KeyKind::Ed25519,
                scope: Some(vec!["docker".into(), "unraid".into()]),
            }]
        );
        add(&dir, "totp", &k, None).unwrap();
        assert!(!dir.join("totp.scope").exists());
        assert!(remove(&dir, "totp").unwrap());
        assert!(!remove(&dir, "totp").unwrap());
        assert!(list(&dir).unwrap().is_empty());
    }

    #[test]
    fn bad_names_and_scopes_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let k = ApproverKey::new(KeyKind::Ed25519, &ed(), None).unwrap();
        assert!(add(home.path(), "../x", &k, None).is_err());
        assert!(add(home.path(), "a", &k, Some(&["../etc".into()])).is_err());
        assert!(add(home.path(), "a", &k, Some(&[])).is_err());
    }

    #[test]
    fn an_enrolled_key_is_what_the_grant_gate_reads() {
        use crate::plugin_grant::Approver;
        let home = tempfile::tempdir().unwrap();
        let store = crate::plugin_apply::TrustStore {
            dir: home.path().join("approvers"),
            anchor: home.path().to_path_buf(),
            owner_uid: unsafe { libc::geteuid() },
        };
        let k = ApproverKey::new(KeyKind::Ed25519, &ed(), None).unwrap();
        add(&store.dir, "passkey", &k, None).unwrap();
        let gate = crate::plugin_grant::GrantGate {
            approvers: store.clone(),
            nonces: crate::plugin_apply::TrustStore {
                dir: home.path().join("nonces"),
                ..store
            },
            host: "h".into(),
        };
        let a = crate::plugin_grant::test_approver::TestApprover::new("passkey", 9);
        let mut req = crate::plugin_apply::PluginApplyRequest {
            plugin: "docker".into(),
            op: "x".into(),
            payload: None,
            grant: None,
        };
        let claims = a.claims(&req, "h", "nonce-0123456789abcdef", &"a".repeat(64));
        req.grant = Some(a.approve(&claims).unwrap());
        gate.check(&req, crate::plugin_grant::now_secs()).unwrap();
    }

    #[test]
    fn the_sudoers_drop_in_never_grants_approver_enrolment() {
        let c = crate::sysadmin::sudoers_contents_for_test("orca", "/usr/local/bin/orca");
        assert!(!c.contains("approver"));
    }
}
