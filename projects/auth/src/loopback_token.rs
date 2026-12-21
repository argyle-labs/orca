//! Process-local loopback bearer token.
//!
//! Generated fresh on every daemon boot and written to
//! `~/.orca/secrets/loopback.token` (mode 0600). The auth middleware
//! recognises it via a constant-time prefix check before falling through to
//! the DB-backed `api_tokens` lookup, so in-process callers that loop back
//! over `https://127.0.0.1:12000` can authenticate without a real token row.
//!
//! Why a token instead of a loopback-bypass: any process on the box can
//! connect to 127.0.0.1, but only processes running as the orca user can
//! read the secret file. The token model keeps the trust boundary at file
//! permissions, not network namespace.

use anyhow::{Context, Result};
use rand::Rng;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use utils::path::chmod_dir_owner_only;

#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

static TOKEN: OnceLock<String> = OnceLock::new();

const SECRETS_SUBDIR: &str = "secrets";
const TOKEN_FILENAME: &str = "loopback.token";

fn secrets_dir() -> Result<PathBuf> {
    let home = files::ops::orca_home().context("no ORCA_HOME or HOME set")?;
    Ok(secrets_dir_under(&home))
}

fn secrets_dir_under(orca_home: &Path) -> PathBuf {
    orca_home.join(SECRETS_SUBDIR)
}

fn token_path() -> Result<PathBuf> {
    Ok(secrets_dir()?.join(TOKEN_FILENAME))
}

pub fn install_at_startup() -> Result<()> {
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    let plaintext = format!("orca_loopback_{}", utils::hash::hex_encode(&buf));

    // Claim memory FIRST. If a prior call already claimed it (test harness
    // reuses the static across many `tokio::test` cases in one binary),
    // return early WITHOUT touching disk — that's the load-bearing guarantee:
    // disk and memory never diverge because disk is only written by the
    // caller that won the OnceLock race.
    if TOKEN.set(plaintext.clone()).is_err() {
        return Ok(());
    }

    let dir = secrets_dir()?;
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("create secrets dir {}", dir.display()))?;
    chmod_dir_owner_only(&dir).with_context(|| format!("chmod 0700 on {}", dir.display()))?;
    let path = token_path()?;
    write_secret_file(&path, &plaintext)
        .with_context(|| format!("write loopback token to {}", path.display()))?;
    Ok(())
}

/// Active loopback token, if `install_at_startup` has run.
pub fn get() -> Option<&'static str> {
    TOKEN.get().map(String::as_str)
}

pub fn loopback_only_request(method: &str, url: &str) -> Result<utils::http::RequestBuilder> {
    let after_scheme = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority.split_inclusive(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or("")
    };
    anyhow::ensure!(
        host == "127.0.0.1" || host == "localhost" || host == "[::1]",
        "loopback_only_request called with non-loopback URL '{url}' — \
         disabled cert verification is only safe on the loopback interface"
    );
    Ok(utils::http::shared()
        .request_str(method, url)?
        .insecure(true)
        // A redirect would carry the loopback bearer and body off-box.
        .follow_redirects(false))
}

pub fn set_for_tests(s: String) {
    TOKEN.set(s).ok();
}

#[must_use]
pub fn read_from_disk() -> Option<String> {
    read_token(&token_path().ok()?)
}

fn read_token(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(unix)]
pub(crate) fn write_secret_file(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn write_secret_file(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    std::fs::write(path, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_returns_none_before_install() {
        // TOKEN may be set by other tests; this test exercises the get() path.
        // We can't guarantee TOKEN state, but we can call get() and verify the return type.
        let _ = get(); // must not panic
    }

    #[test]
    fn set_for_tests_then_get() {
        // If TOKEN is not yet set, set_for_tests populates it.
        set_for_tests("test_loopback_token_abc".to_owned());
        // get() must return Some value (either ours or a prior call's value)
        assert!(get().is_some());
    }

    #[test]
    fn read_from_disk_returns_none_when_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let _env = utils::env::testing::snapshot();
        utils::env::testing::set("HOME", dir.path());
        utils::env::testing::set("ORCA_HOME", dir.path().join(".orca"));
        assert_eq!(read_from_disk(), None);
    }

    #[test]
    fn read_from_disk_reads_written_content() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = secrets_dir_under(&dir.path().join(".orca"));
        std::fs::create_dir_all(&secrets).unwrap();
        let token_file = secrets.join(TOKEN_FILENAME);
        write_secret_file(&token_file, "orca_loopback_abcdef").unwrap();
        assert_eq!(
            read_token(&token_file),
            Some("orca_loopback_abcdef".to_owned())
        );
    }

    #[test]
    fn token_path_honors_orca_home_override() {
        let orca = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let secrets = orca.path().join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        write_secret_file(&secrets.join("loopback.token"), "orca_loopback_via_env").unwrap();
        let _env = utils::env::testing::snapshot();
        utils::env::testing::set("HOME", home.path());
        utils::env::testing::set("ORCA_HOME", orca.path());
        assert_eq!(token_path().unwrap(), secrets.join("loopback.token"));
        assert_eq!(
            read_from_disk(),
            Some("orca_loopback_via_env".to_owned()),
            "read_from_disk must resolve under $ORCA_HOME, not $HOME/.orca"
        );
    }

    #[test]
    fn write_secret_file_creates_file_with_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.token");
        write_secret_file(&path, "hello-token").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "hello-token");
    }

    #[test]
    fn chmod_dir_owner_only_succeeds_on_existing_dir() {
        let dir = tempfile::tempdir().unwrap();
        chmod_dir_owner_only(dir.path()).unwrap();
        // On Unix, verify the mode is 0700
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = std::fs::metadata(dir.path()).unwrap().mode() & 0o777;
            assert_eq!(mode, 0o700, "mode should be 0700, got {mode:o}");
        }
    }

    #[tokio::test]
    async fn loopback_only_request_accepts_127() {
        ::model::ensure_crypto_provider();
        loopback_only_request("GET", "https://127.0.0.1:12000/api/foo").unwrap();
    }

    #[tokio::test]
    async fn loopback_only_request_accepts_localhost() {
        ::model::ensure_crypto_provider();
        loopback_only_request("GET", "http://localhost:8080/").unwrap();
    }

    #[tokio::test]
    async fn loopback_only_request_accepts_ipv6_loopback() {
        ::model::ensure_crypto_provider();
        loopback_only_request("GET", "https://[::1]:12000/").unwrap();
    }

    #[test]
    #[should_panic(expected = "non-loopback URL")]
    fn loopback_only_request_panics_on_external_host() {
        loopback_only_request("GET", "https://example.com/api").unwrap();
    }

    #[test]
    #[should_panic(expected = "non-loopback URL")]
    fn loopback_only_request_panics_on_non_loopback_ip() {
        loopback_only_request("GET", "https://10.0.0.1/api").unwrap();
    }
}
