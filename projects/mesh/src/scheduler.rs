use anyhow::{Context, Result};
use db::ports::mesh_port;
use rand::Rng;
use rustls::pki_types::ServerName;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use wire::framing::{read_frame, write_frame};
use wire::jsonrpc::{Message, Request};

use super::pki_dir;
use db::mesh as pdb;
use system::periodic;

const TICK_INTERVAL: Duration = Duration::from_secs(15);
pub const OFFER_TTL_SECS: i64 = 600;
const PAIRING_CODE_LEN: usize = 6;

pub fn spawn(ctx: Arc<contract::ToolCtx>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(warm_local_summary());
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "mesh.scheduler.run",
            initial_delay: Duration::ZERO,
            interval: TICK_INTERVAL,
        },
        periodic::boxed(move || {
            let ctx = Arc::clone(&ctx);
            async move { tick(&ctx).await }
        }),
    )
}

async fn tick(ctx: &contract::ToolCtx) -> Result<()> {
    let active_ids: std::collections::HashSet<String> = db::pool::with_pooled_or_open(|conn| {
        Ok(pdb::list_peers(conn)?
            .into_iter()
            .map(|p| p.peer_id)
            .collect())
    })?;
    if let Err(e) = crate::refresh_roster() {
        tracing::warn!("mesh.scheduler roster refresh failed: {e:#}");
    }
    crate::peer_info::retain_only(&active_ids, TICK_INTERVAL);
    contract::swr::warm_roster(ctx);
    Ok(())
}

async fn warm_local_summary() {
    retry_with_backoff(|| async {
        let config = db::startup::shared_config()?;
        system::host::warm_local_summary(&contract::ToolCtx::new(config)).await
    })
    .await;
}

async fn retry_with_backoff<F, Fut>(mut attempt: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut backoff = utils::time::Backoff::new(Duration::from_secs(1), TICK_INTERVAL);
    while let Err(e) = attempt().await {
        tracing::warn!("mesh.scheduler system.detail warm failed: {e:#}");
        tokio::time::sleep(backoff.fail()).await;
    }
}

#[must_use]
pub fn mint_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTVWXYZ23456789";
    let mut buf = [0u8; PAIRING_CODE_LEN];
    rand::rng().fill_bytes(&mut buf);
    buf.iter()
        .filter_map(|&b| ALPHABET.get(usize::from(b) % ALPHABET.len()))
        .map(|&c| char::from(c))
        .collect()
}

pub(crate) fn self_advertised_addrs() -> Vec<String> {
    let Ok(rows) = db::pool::with_pooled_or_open(db::host_addressing::list_host_addressing) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "lan_v4" | "lan_v6" | "tailscale_v4" | "tailscale_v6"
            )
        })
        .map(|r| r.value)
        .collect()
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct OfferBody<'a> {
    inviter_peer_id: &'a str,
    inviter_hostname: &'a str,
    inviter_addr: &'a str,
    inviter_port: u16,
    mesh_ca_cert_pem: &'a str,
    mesh_id: &'a str,
    code_hash: String,
    expires_at: i64,
    inviter_display_name: &'a str,
    inviter_addrs: Vec<String>,
}

pub async fn push_offer(
    joiner_addr: &str,
    joiner_port: u16,
    joiner_pubkey_fp: &str,
    code: &str,
    mesh_id: &str,
) -> Result<()> {
    let pki_d = pki_dir();
    let signing = pki::load_or_init_bootstrap_key(&pki_d)?;
    let mesh_ca_cert_pem =
        std::fs::read_to_string(pki::mesh_ca_cert_path(&pki_d)).context("read mesh CA cert")?;

    let inviter_hostname = system::host_identity::hostname().to_owned();
    let inviter_peer_id = system::host_identity::machine_id().to_owned();

    let body = OfferBody {
        inviter_peer_id: &inviter_peer_id,
        inviter_hostname: &inviter_hostname,
        inviter_addr: "",
        inviter_port: mesh_port(),
        mesh_ca_cert_pem: &mesh_ca_cert_pem,
        mesh_id,
        code_hash: pdb::hash_code(code),
        expires_at: now_secs() + OFFER_TTL_SECS,
        inviter_display_name: &inviter_hostname,
        inviter_addrs: self_advertised_addrs(),
    };
    let env = pki::sign_envelope(&signing, &body)?;

    let verifier = pki::pinned_bootstrap_verifier(joiner_pubkey_fp.to_owned());
    let connector = TlsConnector::from(Arc::new(crate::bootstrap_client_tls(verifier)?));

    let target = format!("{joiner_addr}:{joiner_port}");
    let tcp = TcpStream::connect(&target)
        .await
        .with_context(|| format!("dial {target}"))?;
    let sni = ServerName::try_from(pki::MESH_BOOTSTRAP_SAN)
        .context("bootstrap SNI")?
        .to_owned();
    let mut tls = connector
        .connect(sni, tcp)
        .await
        .context("bootstrap TLS handshake")?;

    let req = Request::new(1, "mesh/offer", Some(serde_json::to_value(&env)?));
    write_frame(&mut tls, &serde_json::to_vec(&req)?).await?;

    let raw = tokio::time::timeout(Duration::from_secs(10), read_frame(&mut tls))
        .await
        .context("mesh/offer response timed out")??;
    let msg: Message = serde_json::from_slice(&raw)?;
    let Message::Response(resp) = msg else {
        anyhow::bail!("non-response frame");
    };
    if let Some(err) = resp.error {
        anyhow::bail!("joiner rejected offer: {}", err.message);
    }
    Ok(())
}

use utils::time::now_secs_since_epoch as now_secs;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_warm_up_retries_with_backoff_until_it_succeeds() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let started = tokio::time::Instant::now();
        retry_with_backoff(|| async {
            let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n < 3 {
                anyhow::bail!("not yet")
            }
            Ok(())
        })
        .await;
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 4);
        assert_eq!(started.elapsed(), Duration::from_secs(1 + 2 + 4));
    }

    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTVWXYZ23456789";

    #[test]
    fn mint_pairing_code_length() {
        assert_eq!(mint_pairing_code().len(), PAIRING_CODE_LEN);
    }

    #[test]
    fn mint_pairing_code_only_valid_chars() {
        for _ in 0..50 {
            let code = mint_pairing_code();
            for ch in code.chars() {
                assert!(
                    ALPHABET.contains(&u8::try_from(ch).unwrap()),
                    "unexpected char '{ch}' in code"
                );
            }
        }
    }

    #[test]
    fn mint_pairing_code_excludes_confusable_chars() {
        for _ in 0..200 {
            let code = mint_pairing_code();
            assert!(!code.contains('I'), "I found in code: {code}");
            assert!(!code.contains('L'), "L found in code: {code}");
            assert!(!code.contains('O'), "O found in code: {code}");
            assert!(!code.contains('U'), "U found in code: {code}");
        }
    }

    #[test]
    fn mint_pairing_code_is_uppercase_ascii() {
        for _ in 0..50 {
            let code = mint_pairing_code();
            assert!(code.is_ascii());
            assert_eq!(code, code.to_uppercase());
        }
    }

    #[test]
    fn mint_pairing_code_produces_distinct_values() {
        let codes: std::collections::HashSet<String> =
            (0..20).map(|_| mint_pairing_code()).collect();
        assert!(codes.len() > 15, "suspiciously many collisions");
    }

    #[test]
    fn offer_ttl_is_ten_minutes() {
        assert_eq!(OFFER_TTL_SECS, 600);
    }

    fn with_seeded_db<F: FnOnce()>(seed: &[(&str, &str)], f: F) {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let path = tmp.path().to_path_buf();
        db::with_thread_db_path(&path, || {
            db::pool::with_pooled_or_open(|conn| {
                for (kind, value) in seed {
                    db::host_addressing::upsert_host_addressing(conn, kind, value, "test")?;
                }
                Ok(())
            })
            .unwrap();
            f();
        });
    }

    #[test]
    fn self_advertised_addrs_keeps_only_dialable_kinds() {
        with_seeded_db(
            &[
                ("lan_v4", "10.0.0.5"),
                ("lan_v6", "fe80::1"),
                ("tailscale_v4", "100.64.0.9"),
                ("tailscale_v6", "fd00::2"),
                ("display_name", "nas-11"),
                ("fqdn", "nas-11.orca.local"),
            ],
            || {
                let mut addrs = self_advertised_addrs();
                addrs.sort();
                assert_eq!(
                    addrs,
                    vec![
                        "10.0.0.5".to_owned(),
                        "100.64.0.9".to_owned(),
                        "fd00::2".to_owned(),
                        "fe80::1".to_owned(),
                    ]
                );
            },
        );
    }

    #[test]
    fn self_advertised_addrs_empty_when_no_dialable_rows() {
        with_seeded_db(
            &[("display_name", "nas-12"), ("fqdn", "nas-12.orca.local")],
            || {
                assert!(self_advertised_addrs().is_empty());
            },
        );
    }

    #[test]
    fn self_advertised_addrs_empty_on_empty_db() {
        with_seeded_db(&[], || {
            assert!(self_advertised_addrs().is_empty());
        });
    }

    use crate::fresh_home::with_fresh_home_db as with_home_db;

    #[test]
    #[serial_test::serial(env)]
    fn tick_is_noop_without_ca_key() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            db::pool::with_pooled_or_open(|conn| {
                pdb::upsert_discovery(
                    conn,
                    pdb::DiscoveredPeer {
                        pubkey_fp: "fp-noca",
                        peer_id: None,
                        hostname: "joiner-a",
                        addr: "127.0.0.1",
                        port: 1,
                        state: "unclaimed",
                        can_invite: false,
                    },
                )
            })
            .unwrap();
            tick().await.unwrap();
            let has =
                db::pool::with_pooled_or_open(|conn| pdb::has_open_outbound_offer(conn, "fp-noca"))
                    .unwrap();
            assert!(!has, "no offer should be extended without a CA key");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_does_not_offer_when_not_secure() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, "24647a14a251e863cdf8dcee692f2915").unwrap();
            db::pool::with_pooled_or_open(|conn| {
                pdb::upsert_discovery(
                    conn,
                    pdb::DiscoveredPeer {
                        pubkey_fp: "fp-insecure",
                        peer_id: None,
                        hostname: "joiner-b",
                        addr: "127.0.0.1",
                        port: 1,
                        state: "unclaimed",
                        can_invite: false,
                    },
                )
            })
            .unwrap();
            tick().await.unwrap();
            let has = db::pool::with_pooled_or_open(|conn| {
                pdb::has_open_outbound_offer(conn, "fp-insecure")
            })
            .unwrap();
            assert!(!has, "insecure member must not extend offers");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_never_offers_to_discovered_peer() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            system::host_identity::init(dir.path()).unwrap();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, "24647a14a251e863cdf8dcee692f2915").unwrap();
            db::pool::with_pooled_or_open(|conn| {
                pdb::set_secure(conn, true)?;
                pdb::upsert_discovery(
                    conn,
                    pdb::DiscoveredPeer {
                        pubkey_fp: "fp-claim-me",
                        peer_id: None,
                        hostname: "joiner-c",
                        addr: "127.0.0.1",
                        port: 1,
                        state: "unclaimed",
                        can_invite: false,
                    },
                )
            })
            .unwrap();

            tick().await.unwrap();

            let (has, peers) = db::pool::with_pooled_or_open(|conn| {
                Ok((
                    pdb::has_open_outbound_offer(conn, "fp-claim-me")?,
                    pdb::list_peers(conn)?.len(),
                ))
            })
            .unwrap();
            assert!(!has);
            assert_eq!(peers, 0);
        });
    }
}
