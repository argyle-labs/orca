//! Concrete `DaemonClient` — the CLI/embedder → local-daemon HTTP transport.
//!
//! This is the ONE place the `utils::http` client for the CLI→daemon round-trip
//! lives. `dispatch` defines the [`dispatch::cli::DaemonClient`]
//! trait and routes `exec_local_daemon` / `post_daemon_raw` / `fetch_unit_ops`
//! through it, but links no HTTP stack itself — that is what lets a plugin
//! (which links `dispatch` only for the `register_op!` / `OrcaTool` surface)
//! shed reqwest/rustls entirely. See [[plugins-stay-thin]].
//!
//! The orca binary installs one of these at startup via
//! [`dispatch::cli::set_daemon_client`].

use anyhow::Result;
use dispatch::cli::{DaemonClient, local_daemon_url};
use std::future::Future;
use std::pin::Pin;

/// `utils::http`-backed daemon client. Auth mirrors the web UI: an operator session
/// cookie when present, else the owner-only loopback token minted by the daemon
/// at startup (fresh/headless nodes with no `orca auth login` yet).
pub struct HttpDaemonClient;

impl HttpDaemonClient {
    /// Install the HTTP daemon client as the process-global transport.
    pub fn install() {
        dispatch::cli::set_daemon_client(Box::new(HttpDaemonClient));
    }
}

/// Read the on-disk CLI session id written by `orca auth login`. Mode 0600 at
/// `$ORCA_HOME/session`. `None` if absent / unreadable / empty — the daemon then
/// rejects with 401 and the CLI surfaces "run `orca auth login` first".
fn read_session_id() -> Option<String> {
    let dir = contract::config::orca_home()?;
    let raw = std::fs::read_to_string(dir.join("session")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read the process-local loopback token the daemon minted at startup
/// (`$ORCA_HOME/secrets/loopback.token`, mode 0600). The CLI runs as the daemon
/// owner, so on a host with no operator session yet it can still authenticate to
/// its LOCAL daemon with this owner-only secret. Only ever sent to loopback.
fn read_loopback_token() -> Option<String> {
    let dir = contract::config::orca_home()?;
    let raw = std::fs::read_to_string(dir.join("secrets").join("loopback.token")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

impl DaemonClient for HttpDaemonClient {
    #[allow(clippy::disallowed_types)]
    fn post_tool<'a>(
        &'a self,
        name: &'a str,
        args: serde_json::Value,
        correlation_id: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            let url = format!("{}/api/v1/{}", local_daemon_url(), name);
            let mut req = local_request(utils::http::shared().post(&url)).json(&args);
            if let Some(sid) = read_session_id() {
                // Daemon middleware accepts cookie or bearer for the same session
                // row. Cookie form keeps us bit-for-bit identical to the UI.
                req = req.header("cookie", format!("orca_session={sid}"));
            } else if let Some(tok) = read_loopback_token() {
                req = req.header("authorization", format!("Bearer {tok}"));
            }
            if let Some(cid) = correlation_id {
                req = req.header("x-correlation-id", cid);
            }
            let resp = req
                .send_raw()
                .await
                .map_err(|e| anyhow::anyhow!("POST {url}: {e}"))?;
            let status = resp.status;
            let text = String::from_utf8_lossy(&resp.body).into_owned();
            if !(200..300).contains(&status) {
                return Err(daemon_error(status, name, &text));
            }
            serde_json::from_str(&text)
                .map_err(|e| anyhow::anyhow!("decode {name} output: {e} (body: {text})"))
        })
    }

    #[allow(clippy::disallowed_types)]
    fn get_json<'a>(
        &'a self,
        path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>> {
        Box::pin(async move {
            let url = format!("{}{}", local_daemon_url(), path);
            let mut req = local_request(utils::http::shared().get(&url));
            if let Some(sid) = read_session_id() {
                req = req.header("cookie", format!("orca_session={sid}"));
            } else if let Some(tok) = read_loopback_token() {
                req = req.header("authorization", format!("Bearer {tok}"));
            }
            let resp = req
                .send_raw()
                .await
                .map_err(|e| anyhow::anyhow!("GET {url}: {e}"))?;
            let status = resp.status;
            let text = String::from_utf8_lossy(&resp.body).into_owned();
            if !(200..300).contains(&status) {
                anyhow::bail!(
                    "local daemon returned {status} for GET {path}: {}",
                    text.trim()
                );
            }
            serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("decode GET {path} body: {e}"))
        })
    }
}

/// The error for a non-2xx tool reply. A body carrying a remediation is
/// rebuilt as the typed error, so its kind, code and steps survive (a remediation
/// renders as numbered steps via `OrcaError`'s Display).
fn daemon_error(status: u16, name: &str, text: &str) -> anyhow::Error {
    match serde_json::from_str::<contract::OrcaError>(text) {
        Ok(oe) if oe.remediation.is_some() => oe.into(),
        _ => anyhow::anyhow!("local daemon returned {status} for {name}: {}", text.trim()),
    }
}

/// The local daemon never redirects; following one could replay args off-box.
fn local_request(req: utils::http::RequestBuilder) -> utils::http::RequestBuilder {
    req.follow_redirects(false)
        .no_timeout()
        .max_body(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_reply_decodes_to_the_typed_error_with_its_steps() {
        let body = serde_json::to_string(&contract::container_lifecycle::sign_in_required(
            "container.stop",
        ))
        .unwrap();
        let err = daemon_error(401, "container.update", &body);
        assert!(contract::container_lifecycle::is_sign_in_required(&err));
        let oe = err.downcast_ref::<contract::OrcaError>().expect("typed");
        assert!(
            matches!(
                oe.remediation.as_deref(),
                Some(contract::remediation::Remediation::Manual(_))
            ),
            "{oe:?}"
        );
        assert!(err.to_string().contains("orca auth login"), "{err}");
    }

    #[test]
    fn a_reply_without_a_remediation_stays_plain() {
        let err = daemon_error(500, "x.y", "boom");
        assert!(err.downcast_ref::<contract::OrcaError>().is_none());
        assert!(err.to_string().contains("500"), "{err}");
    }
}
