use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::process::Command;

const MOUNT_EXEC_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretFile {
    pub path: String,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountReq {
    pub source: String,
    pub target: String,
    pub fstype: String,
    pub options: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_file: Option<SecretFile>,
}

#[must_use]
pub fn mount_argv(req: &MountReq) -> Vec<String> {
    let mut argv = vec!["-t".to_owned(), req.fstype.clone()];
    if !req.options.is_empty() {
        argv.push("-o".to_owned());
        argv.push(req.options.clone());
    }
    argv.push("--".to_owned());
    argv.push(req.source.clone());
    argv.push(req.target.clone());
    argv
}

#[must_use]
pub fn make_rshared_argv(target: &str) -> Vec<String> {
    vec!["--make-rshared".to_owned(), target.to_owned()]
}

#[must_use]
pub fn umount_argv(target: &str) -> Vec<String> {
    vec![
        "-l".to_owned(),
        "-f".to_owned(),
        "--".to_owned(),
        target.to_owned(),
    ]
}

pub async fn run_mount(req: &MountReq) -> Result<(), String> {
    if let Err(e) = tokio::fs::create_dir_all(&req.target).await {
        let _released = run_umount(&req.target).await;
        if let Err(e2) = tokio::fs::create_dir_all(&req.target).await {
            return Err(format!(
                "create mountpoint {}: {e2} (stale-release retry after: {e})",
                req.target
            ));
        }
    }
    if let Some(sf) = &req.secret_file {
        materialize_secret_file(sf).await?;
    }
    exec("mount", &mount_argv(req)).await?;
    match exec("mount", &make_rshared_argv(&req.target)).await {
        Ok(()) => tracing::debug!(target = %req.target, "mountpoint set rshared"),
        Err(e) => tracing::warn!(
            target = %req.target,
            error = %e,
            "make-rshared failed; mount succeeded but stale-bind-after-remount protection (#402) not set"
        ),
    }
    Ok(())
}

pub(crate) async fn materialize_secret_file(sf: &SecretFile) -> Result<(), String> {
    if !plugin_toolkit::storage::is_valid_secret_file_path(&sf.path) {
        return Err(format!(
            "refused non-allowlisted secret-file path: {}",
            sf.path
        ));
    }
    crate::autofs::write_atomic(&sf.path, &sf.contents, Some(0o600))
        .await
        .map_err(|e| format!("write secret-file {}: {e}", sf.path))
}

pub async fn run_umount(target: &str) -> Result<(), String> {
    match exec("umount", &umount_argv(target)).await {
        Ok(()) => Ok(()),
        Err(e) if e.contains("not mounted") || e.contains("not found") => Ok(()),
        Err(e) => Err(e),
    }
}

async fn exec(program: &str, argv: &[String]) -> Result<(), String> {
    let child = Command::from(utils::command::new(program))
        .args(argv)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn {program}: {e}"))?;
    let out = match tokio::time::timeout(MOUNT_EXEC_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("wait {program}: {e}")),
        Err(_) => {
            return Err(format!(
                "{program} timed out after {}s (source unreachable) — killed",
                MOUNT_EXEC_TIMEOUT.as_secs()
            ));
        }
    };
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(source: &str, opts: &str) -> MountReq {
        MountReq {
            source: source.to_owned(),
            target: "/mnt/data".to_owned(),
            fstype: "nfs4".to_owned(),
            options: opts.to_owned(),
            secret_file: None,
        }
    }

    #[test]
    fn mount_argv_full_spec() {
        let argv = mount_argv(&req(
            "10.0.0.10:/mnt/user/data",
            "vers=4.2,soft,softreval,timeo=50,retrans=2,nconnect=4,actimeo=30",
        ));
        assert_eq!(
            argv,
            [
                "-t",
                "nfs4",
                "-o",
                "vers=4.2,soft,softreval,timeo=50,retrans=2,nconnect=4,actimeo=30",
                "--",
                "10.0.0.10:/mnt/user/data",
                "/mnt/data",
            ]
        );
    }

    #[test]
    fn mount_argv_omits_dash_o_when_no_options() {
        let argv = mount_argv(&req("10.0.0.10:/mnt/user/data", ""));
        assert_eq!(
            argv,
            ["-t", "nfs4", "--", "10.0.0.10:/mnt/user/data", "/mnt/data"]
        );
        assert!(!argv.iter().any(|a| a == "-o"), "no empty -o");
    }

    #[test]
    fn mount_argv_double_dash_precedes_source() {
        let argv = mount_argv(&req("10.0.0.10:/mnt/user/data", "ro"));
        let dd = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(&argv[dd + 1..], ["10.0.0.10:/mnt/user/data", "/mnt/data"]);
    }

    #[test]
    fn make_rshared_argv_names_target() {
        assert_eq!(
            make_rshared_argv("/mnt/data"),
            ["--make-rshared", "/mnt/data"]
        );
    }

    #[test]
    fn umount_argv_is_lazy_force_guarded() {
        assert_eq!(umount_argv("/mnt/data"), ["-l", "-f", "--", "/mnt/data"]);
    }
}
