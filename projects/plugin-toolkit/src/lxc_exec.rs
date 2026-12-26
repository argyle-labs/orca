pub const ORCA_BIN_ENV: &str = "ORCA_BIN";

#[derive(Debug, Clone, Default, crate::serde::Serialize, crate::serde::Deserialize)]
#[serde(crate = "crate::serde")]
pub struct LxcExecResult {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub error: String,
    pub stdout_b64: String,
    pub stderr_b64: String,
    pub stdout_len: usize,
    pub stderr_len: usize,
    #[serde(flatten)]
    pub truncation: Truncation,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, crate::serde::Serialize, crate::serde::Deserialize,
)]
#[serde(crate = "crate::serde")]
pub struct Truncation {
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

impl LxcExecResult {
    pub fn stdout_bytes(&self) -> anyhow::Result<Vec<u8>> {
        utils::encoding::base64_decode(&self.stdout_b64)
    }

    pub fn stderr_bytes(&self) -> anyhow::Result<Vec<u8>> {
        utils::encoding::base64_decode(&self.stderr_b64)
    }
}

pub async fn lxc_exec(vmid: u32, argv: &[&str]) -> anyhow::Result<LxcExecResult> {
    let payload = crate::serde_json::json!({ "vmid": vmid, "argv": argv }).to_string();
    if let Some(out) = crate::capsink::privileged_route(crate::abi::LXC_EXEC, &payload) {
        let out = out?;
        return helper_result(out.success, out.code, out.stdout.as_bytes(), &out.stderr);
    }
    match utils::env::var(ORCA_BIN_ENV).filter(|bin| !bin.is_empty()) {
        Some(orca_bin) => via_orca(&orca_bin, &payload).await,
        None => via_direct_pct(vmid, argv).await,
    }
}

async fn via_orca(orca_bin: &str, payload: &str) -> anyhow::Result<LxcExecResult> {
    let out = utils::privileged::run(utils::privileged::PrivilegedCall::new(
        [orca_bin, "admin", "lxc-exec"],
        payload,
        utils::privileged::LXC_EXEC_HELPER_TIMEOUT,
    ))
    .await
    .map_err(|e| anyhow::anyhow!("spawn `sudo {orca_bin} admin lxc-exec`: {e}"))?;
    helper_result(
        out.success,
        out.code,
        &out.stdout,
        &String::from_utf8_lossy(&out.stderr),
    )
}

fn helper_result(
    success: bool,
    code: Option<i32>,
    stdout: &[u8],
    stderr: &str,
) -> anyhow::Result<LxcExecResult> {
    if !success {
        anyhow::bail!(
            "lxc-exec privileged helper failed (exit {}): {}. Is the `orca admin \
             lxc-exec` sudoers grant installed on this Proxmox host? (run `system \
             create --service-user <u>` to converge it)",
            code.map_or_else(|| "signal".into(), |c| c.to_string()),
            stderr.trim()
        );
    }
    serde_json::from_slice::<LxcExecResult>(stdout).map_err(|e| {
        anyhow::anyhow!(
            "parse lxc-exec result: {e}: {}",
            String::from_utf8_lossy(stdout).trim()
        )
    })
}

async fn via_direct_pct(vmid: u32, argv: &[&str]) -> anyhow::Result<LxcExecResult> {
    let vmid = vmid.to_string();
    let out = utils::privileged::run(utils::privileged::PrivilegedCall::new(
        ["/usr/sbin/pct", "exec", vmid.as_str(), "--"]
            .into_iter()
            .chain(argv.iter().copied()),
        Vec::new(),
        utils::privileged::LXC_EXEC_HELPER_TIMEOUT,
    ))
    .await
    .map_err(|e| anyhow::anyhow!("spawn `sudo pct exec`: {e}"))?;
    Ok(LxcExecResult {
        success: out.success,
        exit_code: out.code,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        error: String::new(),
        stdout_b64: utils::encoding::base64_encode(&out.stdout),
        stderr_b64: utils::encoding::base64_encode(&out.stderr),
        stdout_len: out.stdout.len(),
        stderr_len: out.stderr.len(),
        truncation: Truncation::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_bytes_come_from_b64() {
        let r: LxcExecResult = serde_json::from_str(
            r#"{"success":true,"exit_code":0,"stdout":"a\ufffd","stderr":"","error":"","stdout_b64":"Yf8K","stderr_b64":"","stdout_len":3,"stderr_len":0,"stdout_truncated":false,"stderr_truncated":false}"#,
        )
        .unwrap();
        assert_eq!(r.stdout_bytes().unwrap(), b"a\xff\n");
        assert!(r.stderr_bytes().unwrap().is_empty());
    }

    #[test]
    fn a_result_without_b64_fields_is_refused() {
        let err = serde_json::from_str::<LxcExecResult>(
            r#"{"success":true,"exit_code":0,"stdout":"hi","stderr":"","error":""}"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("stdout_b64"), "{err}");
    }

    #[test]
    fn lxc_exec_runs_over_the_cap() {
        let (out, cap, json) = crate::capsink::record_cap_call(
            r#"{"success":true,"code":0,"stdout":"{\"success\":true,\"exit_code\":0,\"stdout\":\"hi\",\"stderr\":\"\",\"error\":\"\",\"stdout_b64\":\"aGk=\",\"stderr_b64\":\"\",\"stdout_len\":2,\"stderr_len\":0,\"stdout_truncated\":false,\"stderr_truncated\":false}","stderr":""}"#,
            || crate::reactor::block_on(lxc_exec(7, &["true"])),
        );
        let out = out.unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, "hi");
        assert_eq!(cap, crate::abi::LXC_EXEC);
        let op: LxcOp = serde_json::from_str(&json).unwrap();
        assert_eq!((op.vmid, op.argv), (7, vec!["true".to_owned()]));
    }

    #[derive(crate::serde::Deserialize)]
    #[serde(crate = "crate::serde")]
    struct LxcOp {
        vmid: u32,
        argv: Vec<String>,
    }

    #[test]
    fn a_failed_helper_is_an_error_not_a_result() {
        let err = helper_result(false, Some(1), b"", "sudo: a password is required").unwrap_err();
        assert!(err.to_string().contains("password is required"));
    }
}
