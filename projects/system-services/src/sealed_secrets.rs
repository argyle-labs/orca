use std::io::Write as _;
use std::path::{Component, Path};
use std::sync::Arc;

use plugin_toolkit::deploy_target::{self, DeployError, SealRequest};

struct SystemdCredsSealer;

pub fn install() {
    deploy_target::install_secret_sealer(Arc::new(SystemdCredsSealer));
}

fn refuse(why: impl std::fmt::Display) -> DeployError {
    DeployError::Other(format!("sealed secret delivery: {why}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SealKey {
    Tpm2Pcr7,
    Host,
}

impl SealKey {
    const fn args(self) -> &'static [&'static str] {
        match self {
            Self::Tpm2Pcr7 => &["--with-key=tpm2", "--tpm2-pcrs=7"],
            Self::Host => &["--with-key=host"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Secure,
    Insecure,
}

fn choose_key(has_tpm2: bool, tier: Tier) -> Result<SealKey, DeployError> {
    match (has_tpm2, tier) {
        (true, _) => Ok(SealKey::Tpm2Pcr7),
        (false, Tier::Secure) => Ok(SealKey::Host),
        (false, Tier::Insecure) => Err(refuse(
            "an insecure member seals secrets only to a TPM2, and this host has none",
        )),
    }
}

fn has_tpm2() -> bool {
    utils::command::new("systemd-creds")
        .arg("has-tpm2")
        .arg("--quiet")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn ensure_under_root(root: &Path, credential: &Path) -> Result<(), DeployError> {
    let rel = credential
        .strip_prefix(root)
        .map_err(|_| refuse("credential path is outside the credentials root"))?;
    let normal = rel.components().all(|c| matches!(c, Component::Normal(_)));
    if normal && rel.components().count() == 3 {
        Ok(())
    } else {
        Err(refuse(
            "credential path is not root/<workload>/<launch>/<file>",
        ))
    }
}

fn private_dir(dir: &Path) -> Result<(), DeployError> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| refuse(format!("create {}: {e}", dir.display())))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| refuse(format!("restrict {}: {e}", dir.display())))
}

fn encrypt(key: SealKey, name: &str, value: &[u8], out: &Path) -> Result<(), DeployError> {
    let mut child = utils::command::new("systemd-creds")
        .arg("encrypt")
        .args(key.args())
        .args(["--name", name, "-"])
        .arg(out)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| refuse(format!("systemd-creds is required to seal secrets: {e}")))?;
    let fed = child
        .stdin
        .take()
        .ok_or_else(|| refuse("systemd-creds stdin unavailable"))
        .and_then(|mut stdin| {
            stdin
                .write_all(value)
                .map_err(|e| refuse(format!("feed systemd-creds: {e}")))
        });
    let output = child
        .wait_with_output()
        .map_err(|e| refuse(format!("systemd-creds: {e}")))?;
    fed?;
    if output.status.success() {
        Ok(())
    } else {
        Err(refuse(format!(
            "systemd-creds encrypt failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[async_trait::async_trait]
impl deploy_target::SecretSealer for SystemdCredsSealer {
    async fn seal(&self, req: SealRequest<'_>) -> Result<(), DeployError> {
        let root =
            deploy_target::credentials_root().ok_or_else(|| refuse("orca home is unknown"))?;
        ensure_under_root(&root, req.credential)?;
        if let Some(why) = req.file.validation_error() {
            return Err(refuse(why));
        }
        let insecure = db::pool::with_pooled_or_open(secrets::is_insecure_member)
            .map_err(|e| refuse(format!("read mesh tier: {e:#}")))?;
        let resolved = auth::secrets::resolve_source_for(req.owner, &req.file.secret)
            .await
            .map_err(|e| refuse(format!("{}: {e:#}", req.file.target)))?;
        if insecure && resolved.via_mesh {
            return Err(refuse(format!(
                "{}: an insecure member never writes a mesh-pulled secret to disk",
                req.file.target
            )));
        }
        let name = deploy_target::sealed_credential_name(req.container, &req.file.target);
        let out = req.credential.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let tier = if insecure {
                Tier::Insecure
            } else {
                Tier::Secure
            };
            let key = choose_key(has_tpm2(), tier)?;
            if let Some(dir) = out.parent() {
                private_dir(dir)?;
            }
            encrypt(key, &name, resolved.value.expose_secret().as_bytes(), &out)
        })
        .await
        .map_err(refuse)?
    }

    async fn remove(&self, dir: &Path) -> Result<(), DeployError> {
        match tokio::fs::remove_dir_all(dir).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(refuse(format!("remove {}: {e}", dir.display()))),
        }
    }

    async fn retain_only(&self, workload_dir: &Path, keep: &Path) -> Result<(), DeployError> {
        let mut entries = match tokio::fs::read_dir(workload_dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(refuse(format!("read {}: {e}", workload_dir.display()))),
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| refuse(format!("read {}: {e}", workload_dir.display())))?
        {
            let path = entry.path();
            if path != keep {
                self.remove(&path).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_insecure_member_without_a_tpm_refuses_to_seal() {
        assert_eq!(choose_key(true, Tier::Insecure).unwrap(), SealKey::Tpm2Pcr7);
        assert_eq!(choose_key(true, Tier::Secure).unwrap(), SealKey::Tpm2Pcr7);
        assert_eq!(choose_key(false, Tier::Secure).unwrap(), SealKey::Host);
        assert!(choose_key(false, Tier::Insecure).is_err());
    }

    #[test]
    fn credentials_stay_one_directory_below_the_root() {
        let root = Path::new("/home/orca/credentials");
        ensure_under_root(root, &root.join("w-abc/g-1/orca-x.cred")).unwrap();
        for bad in [
            "/etc/shadow",
            "/home/orca/credentials/../x/y/z.cred",
            "/home/orca/credentials/a/b/c/d.cred",
            "/home/orca/credentials/a/x.cred",
        ] {
            assert!(ensure_under_root(root, Path::new(bad)).is_err(), "{bad}");
        }
        let launch =
            deploy_target::sealed_launch_dir(root, "..", "../../etc", &utils::id::Id::mint());
        let derived = deploy_target::sealed_credential_path(&launch, "..", "/t");
        ensure_under_root(root, &derived).unwrap();
    }
}
