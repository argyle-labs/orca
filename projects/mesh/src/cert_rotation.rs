use anyhow::{Context, Result};
use notifications::dismissable::{RaiseInput, Severity};
use rustls::pki_types::ServerName;
use std::cmp::Reverse;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::{info, warn};
use utils::sync::LockExt as _;
use wire::jsonrpc::Request;

use super::pki_dir;
use db::mesh as pdb;
use system::periodic;

const TICK_INTERVAL: Duration = Duration::from_mins(1);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

const RENEW_TIMEOUT: Duration = Duration::from_mins(10);

const BACKOFF_FLOOR_SECS: i64 = 60;
const BACKOFF_CEILING_SECS: i64 = 30 * 60;

const CA_AUTO_ROTATE_DAYS_LEFT: i64 = 65;
const CA_AUTO_ROTATE_OVERLAP_DAYS: i64 = 30;

const NOTIFY_KEY: &str = "mesh.cert_renewal";
const NOTIFY_SOURCE: &str = "mesh.cert_rotation";
const NOTIFY_FIX_ACTION: &str = "systems.patch";
const SINGLE_HOLDER_KEY: &str = "mesh.single_ca_holder";

#[must_use]
pub fn spawn() -> tokio::task::JoinHandle<()> {
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "mesh.cert_rotation.run",
            initial_delay: Duration::from_secs(5),
            interval: TICK_INTERVAL,
            record: periodic::Record::Every,
        },
        periodic::boxed(|| tick(&BACKOFF, DialPolicy::live())),
    )
}

#[derive(Debug, Default)]
struct RenewalBackoff(std::sync::Mutex<(u32, i64)>);

static BACKOFF: RenewalBackoff = RenewalBackoff(std::sync::Mutex::new((0, 0)));

impl RenewalBackoff {
    fn waiting(&self, now: i64) -> bool {
        now < self.0.locked().1
    }

    fn failed(&self, now: i64) {
        let mut state = self.0.locked();
        let wait = BACKOFF_FLOOR_SECS
            .saturating_mul(1_i64 << state.0.min(10))
            .min(BACKOFF_CEILING_SECS);
        *state = (state.0.saturating_add(1), now + wait);
    }

    fn succeeded(&self) {
        *self.0.locked() = (0, 0);
    }
}

async fn tick(backoff: &RenewalBackoff, policy: DialPolicy) -> Result<()> {
    let pki_d = pki_dir();

    if pki::has_mesh_ca_previous(&pki_d)
        && let Err(e) = db::pool::with_pooled_or_open(|conn| {
            if let Ok(Some(expires_at)) = pdb::get_ca_previous_expires_at(conn)
                && now_secs() > expires_at
            {
                if let Err(e) = pki::drop_mesh_ca_previous(&pki_d) {
                    warn!("[cert-rotation] could not drop previous CA: {e:#}");
                } else {
                    if let Err(e) = pdb::set_ca_previous_expires_at(conn, None) {
                        warn!("[cert-rotation] could not clear previous-CA expiry: {e:#}");
                    }
                    info!("[cert-rotation] dropped previous CA (overlap expired)");
                }
            }
            Ok(())
        })
    {
        warn!("[cert-rotation] previous-CA cleanup skipped (db unavailable): {e:#}");
    }

    if let Err(e) = sync_revocations(&pki_d) {
        warn!("[cert-rotation] revocation set not refreshed: {e:#}");
    }

    if !pki::mesh_server_cert_path(&pki_d).exists() {
        return Ok(());
    }

    auto_rotate_ca(&pki_d).await;
    if pki::has_mesh_ca_key(&pki_d) && other_ca_holders(&pki_d).is_ok_and(|h| !h.is_empty()) {
        clear_notification(SINGLE_HOLDER_KEY);
    }

    let now = now_secs();
    let server_pem = read_leaf(&pki::mesh_server_cert_path(&pki_d));
    let client_pem = read_leaf(&pki::mesh_client_cert_path(&pki_d));
    let stale_san = pki::cert_lacks_mesh_san(&server_pem);
    if stale_san {
        info!("[cert-rotation] mesh server cert predates the mesh SAN — renewing");
    }
    let due = |pem: &str| {
        pki::leaf::LeafWindow::of_pem(pem)
            .ok()
            .is_none_or(|w| now >= w.renew_at())
    };
    if !stale_san && !due(&server_pem) && !due(&client_pem) {
        backoff.succeeded();
        clear_notification(NOTIFY_KEY);
        return Ok(());
    }
    if backoff.waiting(now) {
        return Ok(());
    }

    let renewed = tokio::time::timeout(RENEW_TIMEOUT, renew_leaves(&pki_d, policy))
        .await
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "renewal did not finish within {}s",
                RENEW_TIMEOUT.as_secs()
            ))
        });
    match &renewed {
        Ok(()) => {
            backoff.succeeded();
            clear_notification(NOTIFY_KEY);
        }
        Err(e) => {
            backoff.failed(now);
            report_renewal_failure(&server_pem, &client_pem, e, now);
        }
    }
    renewed
}

const SECONDS_PER_DAY: i64 = 86_400;

fn sync_revocations(pki_d: &std::path::Path) -> Result<()> {
    db::pool::with_pooled_or_open(|conn| {
        pki::leaf::set_current(crate::trust_registry::leaf_lifetime(conn, pki_d));
        if db::consistent::leads() {
            prune_as_leader(conn, pki_d);
        }
        pdb::apply_revocations(conn, pki_d, now_secs())
    })
}

fn prune_as_leader(conn: &rusqlite::Connection, pki_d: &std::path::Path) {
    if let Err(e) = db::consistent::prune_expired(now_secs()) {
        tracing::debug!("[mesh] expired rows not pruned: {e:#}");
    }
    let offline = crate::trust_registry::max_offline(conn, pki_d).days();
    if let Err(e) =
        db::consistent::prune_tombstones(now_secs() - i64::from(offline) * SECONDS_PER_DAY)
    {
        tracing::debug!("[mesh] tombstones past the max-offline window not pruned: {e:#}");
    }
}

pub(crate) fn revoke_here(peer_id: &str) -> Result<()> {
    let pki_d = pki_dir();
    let own = system::host_identity::machine_id().to_owned();
    db::pool::with_pooled_or_open(|conn| {
        let identity = pdb::peer_pubkey_fp_raw(conn, peer_id)?.flatten();
        let revocation =
            pki::revocation::Revocation::of_subject(peer_id, identity.as_deref(), now_secs());
        crate::trust_registry::record_revocation(conn, &pki_d, &own, &revocation)
    })?;
    sync_revocations(&pki_d)
}

pub(crate) async fn revoke_system(peer_id: &str, ctx: &contract::ToolCtx) -> Result<()> {
    let pki_d = pki_dir();
    if pki::has_mesh_ca_key(&pki_d) {
        return revoke_here(peer_id);
    }
    let mut last = anyhow::anyhow!("no CA holder is known to sign the revocation of {peer_id}");
    for holder in other_ca_holders(&pki_d)?
        .into_iter()
        .filter(|h| h.peer_id != peer_id)
    {
        let id = match holder.peer_id.parse::<system::system_id::SystemId>() {
            Ok(id) => id,
            Err(e) => {
                last = e.into();
                continue;
            }
        };
        let args = serde_json::json!({ "subject": peer_id });
        match crate::systems::forward::<contract::api::Mutation<crate::MeshInstance>>(
            &id,
            crate::systems::REVOKE_TOOL,
            args,
            ctx,
        )
        .await
        {
            Ok(_) => return Ok(()),
            Err(e) => last = e.context(format!("revocation via CA holder {}", holder.peer_id)),
        }
    }
    Err(last)
}

fn other_ca_holders(pki_d: &std::path::Path) -> Result<Vec<pdb::PeerRow>> {
    let own = system::host_identity::machine_id();
    db::pool::with_pooled_or_open(|conn| {
        Ok(pdb::list_peers(conn)?
            .into_iter()
            .filter(|p| p.departed_at.is_none() && p.peer_id != own)
            .filter(|p| crate::trust_registry::is_registered_secure(conn, pki_d, &p.peer_id))
            .collect())
    })
}

pub(crate) async fn renew_own_leaves(pki_d: &std::path::Path) -> Result<()> {
    renew_leaves(pki_d, DialPolicy::live()).await
}

async fn renew_leaves(pki_d: &std::path::Path, policy: DialPolicy) -> Result<()> {
    if pki::has_mesh_ca_key(pki_d) && other_ca_holders(pki_d)?.is_empty() {
        return renew_as_sole_holder(pki_d);
    }
    refresh_via_peer(policy).await
}

fn renew_as_sole_holder(pki_d: &std::path::Path) -> Result<()> {
    let host = system::host_identity::machine_id().to_owned();
    pki::reissue_mesh_server_cert(pki_d, &host).context("renew mesh server cert")?;
    pki::reissue_mesh_client_cert(pki_d, &host).context("renew mesh client cert")?;
    info!(target: "audit", system = %host, "mesh leaves self-renewed by the sole CA holder");
    let input = RaiseInput {
        key: SINGLE_HOLDER_KEY.to_owned(),
        source: NOTIFY_SOURCE.to_owned(),
        kind: String::new(),
        subject: String::new(),
        source_ref: None,
        severity: Severity::Warn,
        actionable: true,
        fix: Some(notifications::dismissable::Fix {
            url: None,
            remediation: Some(contract::Remediation::Automatic {
                tool: NOTIFY_FIX_ACTION.to_owned(),
                args: contract::JsonAny::default(),
            }),
        }),
        title: format!(
            "{} is the only mesh CA holder and renews its own certificates",
            system::host_identity::display_hostname()
        ),
        body: Some(
            "Promote a second member with `systems.patch tier=secure`; from then on every \
             renewal is signed by another CA holder."
                .to_owned(),
        ),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        warn!("[cert-rotation] notify raise failed: {e:#}");
    }
    Ok(())
}

pub(crate) fn set_leaf_lifetime(hours: u32) -> Result<()> {
    let lifetime = pki::leaf::LeafLifetime::from_hours(hours)?;
    set_policy(
        pdb::POLICY_LEAF_LIFETIME_HOURS,
        &lifetime.hours().to_string(),
    )?;
    pki::leaf::set_current(lifetime);
    Ok(())
}

pub(crate) fn set_max_offline(days: u16) -> Result<()> {
    let window = pki::leaf::MaxOffline::from_days(days)?;
    set_policy(pdb::POLICY_MAX_OFFLINE_DAYS, &window.days().to_string())
}

fn set_policy(key: &str, value: &str) -> Result<()> {
    let pki_d = pki_dir();
    db::pool::with_pooled_or_open(|conn| {
        crate::trust_registry::set_policy(conn, &pki_d, key, value)
    })
}

async fn auto_rotate_ca(pki_d: &std::path::Path) {
    if !pki::has_mesh_ca_key(pki_d) || pki::has_mesh_ca_previous(pki_d) {
        return;
    }
    let due = std::fs::read_to_string(pki::mesh_ca_cert_path(pki_d))
        .ok()
        .and_then(|pem| pki::cert_days_remaining(&pem).ok())
        .is_some_and(|days| days <= CA_AUTO_ROTATE_DAYS_LEFT);
    if !due || !is_rotation_leader(pki_d) {
        return;
    }
    match crate::cli::rotate_mesh_ca(CA_AUTO_ROTATE_OVERLAP_DAYS).await {
        Ok(()) => info!("[cert-rotation] rotated the mesh CA on its automatic period"),
        Err(e) => warn!("[cert-rotation] automatic mesh CA rotation failed: {e:#}"),
    }
}

fn is_rotation_leader(pki_d: &std::path::Path) -> bool {
    let own = system::host_identity::machine_id();
    other_ca_holders(pki_d).is_ok_and(|h| h.iter().all(|p| own < p.peer_id.as_str()))
}

pub(crate) fn leaf_state() -> Option<pki::leaf::LeafCertState> {
    let pem = std::fs::read_to_string(pki::mesh_client_cert_path(&pki_dir())).ok()?;
    pki::leaf::leaf_state(&pem).ok()
}

fn read_leaf(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        warn!(
            "[cert-rotation] cannot read {}: {e} — treating it as due for renewal",
            path.display()
        );
        String::new()
    })
}

const fn renewal_severity(secs_left: i64, lifetime_secs: i64) -> Severity {
    if secs_left <= lifetime_secs / 8 {
        Severity::Error
    } else {
        Severity::Warn
    }
}

fn soonest_window(server_pem: &str, client_pem: &str) -> Option<pki::leaf::LeafWindow> {
    let server = pki::leaf::LeafWindow::of_pem(server_pem).ok()?;
    let client = pki::leaf::LeafWindow::of_pem(client_pem).ok()?;
    Some(if server.not_after <= client.not_after {
        server
    } else {
        client
    })
}

fn renewal_title(host: &str, secs_left: i64) -> String {
    let hours = secs_left / 3_600;
    if secs_left < 0 {
        format!(
            "Mesh cert renewal failing on {host}: expired {} hours ago",
            -hours
        )
    } else {
        format!("Mesh cert renewal failing on {host}: {hours} hours left")
    }
}

fn not_after(cert_pem: &str) -> String {
    pki::cert_summary(cert_pem)
        .ok()
        .and_then(|s| utils::time::Timestamp::from_unix_seconds(s.expires_at))
        .map_or_else(|| "unparseable".to_owned(), |t| t.to_rfc3339())
}

fn report_renewal_failure(server_pem: &str, client_pem: &str, err: &anyhow::Error, now: i64) {
    let window = soonest_window(server_pem, client_pem);
    warn!("[cert-rotation] mesh cert renewal failed: {err:#}");
    if window
        .as_ref()
        .is_some_and(|w| !w.is_legacy() && now < w.finding_at())
    {
        return;
    }
    let secs_left = window.as_ref().map_or(0, |w| w.not_after - now);
    let lifetime = window.as_ref().map_or_else(
        || pki::leaf::current().secs(),
        pki::leaf::LeafWindow::lifetime_secs,
    );
    let host = system::host_identity::display_hostname();
    let input = RaiseInput {
        key: NOTIFY_KEY.to_owned(),
        source: NOTIFY_SOURCE.to_owned(),
        kind: String::new(),
        subject: String::new(),
        source_ref: None,
        severity: renewal_severity(secs_left, lifetime),
        actionable: true,
        fix: Some(notifications::dismissable::Fix {
            url: None,
            remediation: Some(contract::Remediation::Automatic {
                tool: NOTIFY_FIX_ACTION.to_owned(),
                args: contract::JsonAny::default(),
            }),
        }),
        title: renewal_title(host, secs_left),
        body: Some(format!(
            "{err:#}\nserver notAfter: {}\nclient notAfter: {}\n\
             Renewal needs a reachable secure member other than this one: bring a CA holder \
             back online, or promote another member with `systems.patch tier=secure`.",
            not_after(server_pem),
            not_after(client_pem)
        )),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        warn!("[cert-rotation] notify raise failed: {e:#}");
    }
}

fn clear_notification(key: &str) {
    let active = match notifications::dismissable::get(key) {
        Ok(n) => n.is_some_and(|n| n.state == notifications::dismissable::State::Active),
        Err(e) => {
            warn!("[cert-rotation] notify lookup failed: {e:#}");
            return;
        }
    };
    if active && let Err(e) = notifications::dismissable::dismiss(key) {
        warn!("[cert-rotation] notify dismiss failed: {e:#}");
    }
}

#[derive(Debug, Clone, Copy)]
struct DialPolicy {
    canonical_port: u16,
    exchange_timeout: Duration,
}

impl DialPolicy {
    fn live() -> Self {
        Self {
            canonical_port: db::ports::mesh_port(),
            exchange_timeout: EXCHANGE_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RotationCandidate {
    peer_id: String,
    addr: String,
    port: u16,
    pinned_fp: Option<String>,
}

impl std::fmt::Display for RotationCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} @ {}:{}", self.peer_id, self.addr, self.port)
    }
}

fn peer_candidates(
    p: &pdb::PeerRow,
    targets: &[String],
    canonical_port: u16,
) -> Vec<RotationCandidate> {
    let mut out: Vec<RotationCandidate> = Vec::new();
    for addr in targets {
        for port in [p.peer_port, canonical_port] {
            if !out.iter().any(|c| c.addr == *addr && c.port == port) {
                out.push(RotationCandidate {
                    peer_id: p.peer_id.clone(),
                    addr: addr.clone(),
                    port,
                    pinned_fp: p.pubkey_fp.clone(),
                });
            }
        }
    }
    out
}

async fn first_installed<F, Fut>(
    candidates: Vec<RotationCandidate>,
    exchange_timeout: Duration,
    mut fetch: F,
    install: impl Fn(&str, &str) -> Result<()>,
) -> Result<RotationCandidate>
where
    F: FnMut(RotationCandidate) -> Fut,
    Fut: Future<Output = Result<(String, String)>>,
{
    let mut last_err = anyhow::anyhow!("no dialable candidates");
    for c in candidates {
        let fetched = tokio::time::timeout(exchange_timeout, fetch(c.clone()))
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "exchange timed out after {}ms",
                    exchange_timeout.as_millis()
                ))
            });
        match fetched.and_then(|(client, server)| install(&client, &server)) {
            Ok(()) => return Ok(c),
            Err(e) => {
                warn!("[cert-rotation] refresh via {c} failed: {e:#}");
                last_err = e.context(format!("via {c}"));
            }
        }
    }
    Err(last_err)
}

#[orca::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct LeafPair {
    client_cert_pem: String,
    server_cert_pem: String,
}

impl LeafPair {
    fn into_pems(self) -> (String, String) {
        (self.client_cert_pem, self.server_cert_pem)
    }
}

#[orca::object(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct RefreshCertParams<'a> {
    #[orca(flatten)]
    csrs: &'a crate::listener::RefreshCsrs,
    envelope: pki::SignedEnvelope,
}

const RE_ENROLL_REMEDY: &str = "automatic re-enrolment failed; the reason above comes \
    from the CA holder. If it says the system is revoked, forgotten, unknown or past the \
    max-offline window, rejoin through a CA holder with a fresh join token \
    (`systems.join_token` on the holder, then `systems.rejoin`); otherwise bring a CA holder \
    online and it retries on its own";

async fn refresh_via_peer(policy: DialPolicy) -> Result<()> {
    let client_valid = std::fs::read_to_string(pki::mesh_client_cert_path(&pki_dir()))
        .ok()
        .and_then(|p| pki::leaf::LeafWindow::of_pem(&p).ok())
        .is_some_and(|w| w.not_after > now_secs());
    if client_valid {
        return refresh_via_peer_mtls(policy).await;
    }
    info!("[cert-rotation] mesh leaf expired — re-enrolling with the identity key");
    re_enroll(policy).await.context(RE_ENROLL_REMEDY)
}

async fn re_enroll(policy: DialPolicy) -> Result<()> {
    let host = system::host_identity::machine_id().to_owned();
    let candidates: Vec<RotationCandidate> = refresh_candidates(&host, policy.canonical_port)?
        .into_iter()
        .filter(|c| c.pinned_fp.is_some())
        .collect();
    if candidates.is_empty() {
        anyhow::bail!("no CA holder with a pinned identity is known to re-enrol through");
    }
    let leaves = RefreshLeaves::build(&host)?;
    let fetch = |c: RotationCandidate| {
        let (leaves, host) = (&leaves, &host);
        async move { leaves.re_enroll_via(host, &c).await }
    };
    let install = |client: &str, server: &str| leaves.install(&host, client, server);
    let used = first_installed(candidates, policy.exchange_timeout, fetch, install)
        .await
        .context("every CA holder refused re-enrolment")?;
    info!("[cert-rotation] re-enrolled via {used}");
    Ok(())
}

async fn refresh_via_peer_mtls(policy: DialPolicy) -> Result<()> {
    let host = system::host_identity::machine_id().to_owned();
    let candidates = refresh_candidates(&host, policy.canonical_port)?;
    if candidates.is_empty() {
        anyhow::bail!("no peers available to sign a refresh");
    }

    let leaves = RefreshLeaves::build(&host)?;
    let fetch = |c: RotationCandidate| {
        let (leaves, host) = (&leaves, &host);
        async move {
            crate::clock_skew::with_clock_retry(&c.peer_id, |now| {
                let params = leaves
                    .envelope("mesh/refresh-cert", host, &c.peer_id, now)
                    .map(|envelope| RefreshCertParams {
                        csrs: &leaves.csrs,
                        envelope,
                    });
                let c = c.clone();
                async move { call_refresh(&c.addr, c.port, &params?).await }
            })
            .await
        }
    };
    let install = |client: &str, server: &str| leaves.install(&host, client, server);
    let used = first_installed(candidates, policy.exchange_timeout, fetch, install)
        .await
        .context("all candidate peers refused refresh")?;
    info!("[cert-rotation] refreshed peer certs via {used}");
    Ok(())
}

fn refresh_candidates(host: &str, canonical_port: u16) -> Result<Vec<RotationCandidate>> {
    let mut plans: Vec<(pdb::PeerRow, Vec<String>)> = db::pool::with_pooled_or_open(|conn| {
        let peers = pdb::list_peers(conn)?;
        Ok(peers
            .into_iter()
            .filter(|p| p.departed_at.is_none() && p.peer_id != host)
            .map(|p| {
                let targets = crate::dialer::dial_targets_for_peer(conn, &p.peer_id, &p.peer_addr)
                    .unwrap_or_else(|_| vec![p.peer_addr.clone()]);
                (p, targets)
            })
            .collect())
    })?;
    plans.sort_by_key(|(p, _)| Reverse(p.last_seen_at));
    Ok(plans
        .iter()
        .flat_map(|(p, targets)| peer_candidates(p, targets, canonical_port))
        .collect())
}

struct RefreshLeaves {
    pki_d: std::path::PathBuf,
    signing: pki::BootstrapKey,
    csrs: crate::listener::RefreshCsrs,
    client_key: zeroize::Zeroizing<String>,
    server_key: zeroize::Zeroizing<String>,
}

impl RefreshLeaves {
    fn build(host: &str) -> Result<Self> {
        let pki_d = pki_dir();
        let requests = pki::build_refresh_csrs(host)?;
        let signing = pki::load_or_init_bootstrap_key(&pki_d)?;
        Ok(Self {
            pki_d,
            signing,
            csrs: crate::listener::RefreshCsrs {
                joiner_hostname: host.to_owned(),
                csr_client_pem: requests.client_csr,
                csr_server_pem: requests.server_csr,
            },
            client_key: requests.client_key,
            server_key: requests.server_key,
        })
    }

    fn envelope(
        &self,
        method: &str,
        sender: &str,
        receiver: &str,
        now: i64,
    ) -> Result<pki::SignedEnvelope> {
        pki::sign_bound_envelope(
            &self.signing,
            &self.csrs,
            pki::EnvelopeRoute {
                method,
                sender,
                receiver,
            },
            &utils::id::new(),
            now + REFRESH_ENVELOPE_TTL_SECS,
        )
    }

    async fn re_enroll_via(&self, host: &str, c: &RotationCandidate) -> Result<(String, String)> {
        let pinned = c.pinned_fp.as_deref().unwrap_or_default();
        let ask = crate::re_enroll::ReEnrollBody {
            system_id: host.to_owned(),
            csr_client_pem: None,
            csr_server_pem: None,
        };
        let reply = crate::cli::dial_bootstrap_pub(
            &c.addr,
            c.port,
            pinned,
            crate::re_enroll::METHOD,
            serde_json::to_value(pki::sign_envelope(&self.signing, &ask)?)?,
        )
        .await?;
        let challenge: crate::re_enroll::ReEnrollChallenge =
            serde_json::from_value(reply).context("re-enrol reply carries no challenge")?;
        let answer = crate::re_enroll::ReEnrollBody {
            system_id: host.to_owned(),
            csr_client_pem: Some(self.csrs.csr_client_pem.clone()),
            csr_server_pem: Some(self.csrs.csr_server_pem.clone()),
        };
        let envelope = pki::sign_bound_envelope(
            &self.signing,
            &answer,
            pki::EnvelopeRoute {
                method: crate::re_enroll::METHOD,
                sender: host,
                receiver: &c.peer_id,
            },
            &challenge.nonce,
            challenge.expires_at,
        )?;
        let reply = crate::cli::dial_bootstrap_pub(
            &c.addr,
            c.port,
            pinned,
            crate::re_enroll::METHOD,
            serde_json::to_value(envelope)?,
        )
        .await?;
        let enrolled: crate::re_enroll::ReEnrolled =
            serde_json::from_value(reply).context("re-enrol reply carries no certificates")?;
        Ok((enrolled.client, enrolled.server))
    }

    fn install(&self, host: &str, client: &str, server: &str) -> Result<()> {
        pki::install_refreshed_peer_certs(
            &self.pki_d,
            host,
            &pki::RefreshedPeerCerts {
                client: pki::PeerPems {
                    cert: client,
                    key: &self.client_key,
                },
                server: pki::PeerPems {
                    cert: server,
                    key: &self.server_key,
                },
            },
        )
    }
}

const REFRESH_ENVELOPE_TTL_SECS: i64 = 120;

async fn call_refresh(
    host: &str,
    port: u16,
    params: &RefreshCertParams<'_>,
) -> Result<(String, String)> {
    let pki_d = pki_dir();
    let bundle = pki::load_mesh_client(&pki_d)?;
    let connector = TlsConnector::from(Arc::new(pki::mesh_tls::mesh_client_config(
        &bundle,
        &wire::mesh_frame::ALPN_PROTOCOLS,
    )?));
    let target = format!("{host}:{port}");
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&target))
        .await
        .with_context(|| format!("connect {target} timed out"))?
        .with_context(|| format!("connect {target}"))?;
    let sni = ServerName::try_from(pki::MESH_SERVER_SAN)?.to_owned();
    let mut tls = connector.connect(sni, tcp).await?;

    let req = Request::new(1, "mesh/refresh-cert", Some(serde_json::to_value(params)?));
    let resp = crate::exchange(&mut tls, req, Duration::from_secs(15)).await?;
    if let Some(err) = resp.error {
        anyhow::bail!("peer rejected refresh: {}", err.message);
    }
    let pair: LeafPair = serde_json::from_value(resp.result.context("empty refresh result")?)
        .context("refresh response missing client_cert_pem or server_cert_pem")?;
    Ok(pair.into_pems())
}

use utils::time::now_secs_since_epoch as now_secs;

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CN: &str = "24647a14a251e863cdf8dcee692f2915";

    use crate::fresh_home::with_fresh_home;

    #[serial_test::serial(env)]
    #[test]
    fn tick_is_noop_for_non_member_host() {
        with_fresh_home(|rt| {
            let pki = pki_dir();
            assert!(!pki::mesh_server_cert_path(&pki).exists());
            rt.block_on(rt_now_tick()).unwrap();
            assert!(!pki::mesh_server_cert_path(&pki).exists());
            assert!(!pki::mesh_client_cert_path(&pki).exists());
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn tick_leaves_fresh_certs_untouched() {
        with_fresh_home(|rt| {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            let before_server = std::fs::read_to_string(pki::mesh_server_cert_path(&pki)).unwrap();
            let before_client = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            rt.block_on(rt_now_tick()).unwrap();
            let after_server = std::fs::read_to_string(pki::mesh_server_cert_path(&pki)).unwrap();
            let after_client = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            assert_eq!(before_server, after_server);
            assert_eq!(before_client, after_client);
        });
    }

    use crate::fresh_home::with_fresh_home_db as with_home_db;

    #[test]
    #[serial_test::serial(env)]
    fn refresh_via_peer_mtls_bails_without_any_peers() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let err = refresh_via_peer_mtls(test_policy()).await.unwrap_err();
            assert!(
                err.to_string()
                    .contains("no peers available to sign a refresh"),
                "unexpected error: {err:#}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn refresh_via_peer_mtls_tries_every_member() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &utils::id::new(),
                    hostname: "peer-host",
                    addr: "127.0.0.1",
                    port: 1,
                },
                Some("fp-1"),
                "",
            )
            .unwrap();
            drop(conn);
            let err = refresh_via_peer_mtls(test_policy()).await.unwrap_err();
            assert!(
                err.to_string()
                    .contains("all candidate peers refused refresh"),
                "unexpected error: {err:#}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn refresh_via_peer_mtls_excludes_self_and_departed() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let own = system::host_identity::machine_id().to_owned();
            let departed = utils::id::new();
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &own,
                    hostname: "me",
                    addr: "127.0.0.1",
                    port: 1,
                },
                Some("fp-self"),
                "",
            )
            .unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &departed,
                    hostname: "gone",
                    addr: "127.0.0.1",
                    port: 1,
                },
                Some("fp-gone"),
                "",
            )
            .unwrap();
            pdb::mark_peer_departed(&conn, &departed).unwrap();
            drop(conn);
            let err = refresh_via_peer_mtls(test_policy()).await.unwrap_err();
            assert!(
                err.to_string()
                    .contains("no peers available to sign a refresh"),
                "unexpected error: {err:#}"
            );
        });
    }

    fn seed_unreachable_peer(fp: &str) {
        let conn = db::open_default().unwrap();
        let peer_id = utils::id::new();
        pdb::upsert_peer(
            &conn,
            pdb::PeerEndpoint {
                peer_id: &peer_id,
                hostname: "peer-host",
                addr: "127.0.0.1",
                port: 1,
            },
            Some(fp),
            "",
        )
        .unwrap();
    }

    #[test]
    #[serial_test::serial(env)]
    fn refresh_via_peer_mtls_attempts_dial_then_bails_when_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            seed_unreachable_peer("fp-1");
            let err = refresh_via_peer_mtls(test_policy()).await.unwrap_err();
            assert!(
                err.to_string()
                    .contains("all candidate peers refused refresh"),
                "unexpected error: {err:#}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_drops_previous_ca_when_overlap_expired() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            pki::rotate_mesh_ca(&pki).unwrap();
            assert!(pki::has_mesh_ca_previous(&pki));
            let conn = db::open_default().unwrap();
            pdb::set_ca_previous_expires_at(&conn, Some(1)).unwrap();
            drop(conn);

            rt_now_tick().await.unwrap();

            assert!(!pki::has_mesh_ca_previous(&pki));
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::get_ca_previous_expires_at(&conn).unwrap(), None);
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_keeps_previous_ca_while_overlap_active() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            pki::rotate_mesh_ca(&pki).unwrap();
            assert!(pki::has_mesh_ca_previous(&pki));
            let future = now_secs() + 86_400;
            let conn = db::open_default().unwrap();
            pdb::set_ca_previous_expires_at(&conn, Some(future)).unwrap();
            drop(conn);

            rt_now_tick().await.unwrap();

            assert!(pki::has_mesh_ca_previous(&pki));
            let conn = db::open_default().unwrap();
            assert_eq!(
                pdb::get_ca_previous_expires_at(&conn).unwrap(),
                Some(future)
            );
        });
    }

    #[test]
    fn renewal_severity_thresholds() {
        let lifetime = 12 * 3_600;
        assert_eq!(renewal_severity(3 * 3_600, lifetime), Severity::Warn);
        assert_eq!(renewal_severity(3_600, lifetime), Severity::Error);
        assert_eq!(renewal_severity(0, lifetime), Severity::Error);
        assert_eq!(renewal_severity(-1, lifetime), Severity::Error);
    }

    #[test]
    fn backoff_waits_longer_after_each_failure_and_clears_on_success() {
        let backoff = RenewalBackoff::default();
        assert!(!backoff.waiting(0));
        backoff.failed(0);
        assert!(backoff.waiting(BACKOFF_FLOOR_SECS - 1));
        assert!(!backoff.waiting(BACKOFF_FLOOR_SECS));
        backoff.failed(0);
        assert!(backoff.waiting(2 * BACKOFF_FLOOR_SECS - 1));
        for _ in 0..20 {
            backoff.failed(0);
        }
        assert!(!backoff.waiting(BACKOFF_CEILING_SECS));
        backoff.succeeded();
        assert!(!backoff.waiting(0));
    }

    fn apply_schema() {
        let conn = db::open_default().unwrap();
        db::schema_fragments::apply_fragments(&conn).unwrap();
    }

    fn corrupt_leaves(pki: &std::path::Path) {
        let junk = "-----BEGIN CERTIFICATE-----\nnot a cert\n-----END CERTIFICATE-----\n";
        pki::atomic_write_pem(&pki::mesh_server_cert_path(pki), junk).unwrap();
        pki::atomic_write_pem(&pki::mesh_client_cert_path(pki), junk).unwrap();
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_raises_renewal_notification_when_refresh_fails() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            std::fs::remove_file(pki::mesh_ca_key_path(&pki)).unwrap();
            corrupt_leaves(&pki);

            assert!(rt_now_tick().await.is_err());

            let n = notifications::dismissable::get(NOTIFY_KEY)
                .unwrap()
                .expect("renewal notification raised");
            assert_eq!(n.source, NOTIFY_SOURCE);
            assert_eq!(n.severity, Severity::Error);
            assert!(n.actionable);
            assert!(n.title.contains("0 hours left"), "title: {}", n.title);
            let body = n.body.unwrap_or_default();
            assert!(body.contains("fresh join token"), "body: {body}");
            assert!(body.contains("notAfter"), "body: {body}");
        });
    }

    async fn rt_now_tick() -> Result<()> {
        tick(&RenewalBackoff::default(), DialPolicy::live()).await
    }

    fn test_policy() -> DialPolicy {
        DialPolicy {
            canonical_port: 1,
            exchange_timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn renewal_title_reports_expiry_instead_of_negative_hours() {
        assert_eq!(
            renewal_title("h", 5 * 3_600),
            "Mesh cert renewal failing on h: 5 hours left"
        );
        assert_eq!(
            renewal_title("h", 0),
            "Mesh cert renewal failing on h: 0 hours left"
        );
        assert_eq!(
            renewal_title("h", -2 * 3_600),
            "Mesh cert renewal failing on h: expired 2 hours ago"
        );
    }

    fn peer_row(port: u16) -> pdb::PeerRow {
        pdb::PeerRow {
            peer_id: utils::id::new(),
            peer_hostname: "p".to_owned(),
            peer_addr: "10.0.0.1".to_owned(),
            peer_port: port,
            pubkey_fp: Some("fp".to_owned()),
            first_seen_at: 0,
            last_seen_at: 0,
            departed_at: None,
        }
    }

    fn pairs(cs: &[RotationCandidate]) -> Vec<(&str, u16)> {
        cs.iter().map(|c| (c.addr.as_str(), c.port)).collect()
    }

    #[test]
    fn peer_candidates_try_stored_then_canonical_port_deduped() {
        let p = peer_row(40123);
        let targets = vec![
            "10.0.0.1".to_owned(),
            "box.example".to_owned(),
            "10.0.0.1".to_owned(),
        ];
        assert_eq!(
            pairs(&peer_candidates(&p, &targets, 12002)),
            vec![
                ("10.0.0.1", 40123),
                ("10.0.0.1", 12002),
                ("box.example", 40123),
                ("box.example", 12002),
            ]
        );
        let p = peer_row(12002);
        assert_eq!(
            pairs(&peer_candidates(&p, &targets, 12002)),
            vec![("10.0.0.1", 12002), ("box.example", 12002)]
        );
        assert!(
            peer_candidates(&p, &targets, 12002)
                .iter()
                .all(|c| c.pinned_fp.as_deref() == Some("fp"))
        );
    }

    fn candidate(peer_id: &str) -> RotationCandidate {
        RotationCandidate {
            peer_id: peer_id.to_owned(),
            addr: "127.0.0.1".to_owned(),
            port: 1,
            pinned_fp: None,
        }
    }

    #[test]
    fn bad_returned_leaf_is_rejected_and_next_candidate_tried() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        pki::init_mesh_ca(pki, TEST_CN).unwrap();
        let pki::RefreshCsrPems {
            client_csr: csr_c,
            client_key: key_c,
            server_csr: csr_s,
            server_key: key_s,
        } = pki::build_refresh_csrs(TEST_CN).unwrap();
        let sign = |csr: &str, cn: &str, role| pki::sign_peer_csr(pki, csr, cn, role).unwrap().0;
        let good = (
            sign(&csr_c, TEST_CN, pki::PeerRole::Client),
            sign(&csr_s, TEST_CN, pki::PeerRole::Server),
        );
        let bad = (
            sign(&csr_c, "someone-else", pki::PeerRole::Client),
            good.1.clone(),
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let used = rt
            .block_on(first_installed(
                vec![candidate("bad"), candidate("good")],
                Duration::from_secs(5),
                |c: RotationCandidate| {
                    let r = if c.peer_id == "bad" {
                        bad.clone()
                    } else {
                        good.clone()
                    };
                    async move { Ok(r) }
                },
                |client: &str, server: &str| {
                    pki::install_refreshed_peer_certs(
                        pki,
                        TEST_CN,
                        &pki::RefreshedPeerCerts {
                            client: pki::PeerPems {
                                cert: client,
                                key: &key_c,
                            },
                            server: pki::PeerPems {
                                cert: server,
                                key: &key_s,
                            },
                        },
                    )
                },
            ))
            .unwrap();
        assert_eq!(used.peer_id, "good");
        assert_eq!(
            std::fs::read_to_string(pki::mesh_client_cert_path(pki)).unwrap(),
            good.0
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn stalled_peer_times_out_instead_of_wedging_refresh() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            pki::init_mesh_ca(&pki_dir(), TEST_CN).unwrap();
            let stall = (20_000..pdb::EPHEMERAL_PORT_FLOOR)
                .find_map(|p| std::net::TcpListener::bind(("127.0.0.1", p)).ok())
                .unwrap();
            let port = stall.local_addr().unwrap().port();
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &utils::id::new(),
                    hostname: "stall",
                    addr: "127.0.0.1",
                    port,
                },
                Some("fp"),
                "",
            )
            .unwrap();
            drop(conn);
            let policy = DialPolicy {
                canonical_port: port,
                exchange_timeout: Duration::from_millis(300),
            };
            let err = format!("{:#}", refresh_via_peer_mtls(policy).await.unwrap_err());
            assert!(err.contains("timed out"), "got: {err}");
            drop(stall);
        });
    }

    fn seed_secure_peer(pki: &std::path::Path) -> String {
        let peer_id = utils::id::new();
        let conn = db::open_default().unwrap();
        pdb::upsert_peer(
            &conn,
            pdb::PeerEndpoint {
                peer_id: &peer_id,
                hostname: "holder",
                addr: "127.0.0.1",
                port: 1,
            },
            Some("fp-holder"),
            "",
        )
        .unwrap();
        crate::trust_registry::grant(&conn, pki, &peer_id).unwrap();
        peer_id
    }

    fn test_ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()))
    }

    #[test]
    #[serial_test::serial(env)]
    fn the_sole_ca_holder_renews_itself_and_raises_the_single_holder_finding() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            let before = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            renew_own_leaves(&pki).await.unwrap();
            let after = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            assert_ne!(before, after);
            let n = notifications::dismissable::get(SINGLE_HOLDER_KEY)
                .unwrap()
                .expect("single holder finding raised");
            assert_eq!(n.state, notifications::dismissable::State::Active);
            assert!(n.body.unwrap_or_default().contains("tier=secure"));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_ca_holder_with_a_peer_holder_never_renews_itself() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            seed_secure_peer(&pki);
            let before = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            assert!(renew_own_leaves(&pki).await.is_err());
            let after = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            assert_eq!(before, after);
            assert!(
                notifications::dismissable::get(SINGLE_HOLDER_KEY)
                    .unwrap()
                    .is_none()
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn renewal_with_an_expired_leaf_re_enrols_instead_of_the_bootstrap_refresh() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            std::fs::remove_file(pki::mesh_ca_key_path(&pki)).unwrap();
            seed_unreachable_peer("fp-bootstrap-only");
            corrupt_leaves(&pki);
            let err = format!("{:#}", refresh_via_peer(test_policy()).await.unwrap_err());
            assert!(err.contains("re-enrol"), "got: {err}");
            assert!(!err.contains("refresh-cert-bootstrap"), "got: {err}");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_node_without_the_ca_key_forwards_the_revocation_to_a_ca_holder() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            let holder = seed_secure_peer(&pki);
            std::fs::remove_file(pki::mesh_ca_key_path(&pki)).unwrap();
            let err = format!(
                "{:#}",
                revoke_system("kicked", &test_ctx()).await.unwrap_err()
            );
            assert!(
                err.contains(&format!("revocation via CA holder {holder}")),
                "got: {err}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_node_without_the_ca_key_and_no_known_holder_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            std::fs::remove_file(pki::mesh_ca_key_path(&pki)).unwrap();
            let err = revoke_system("kicked", &test_ctx()).await.unwrap_err();
            assert!(
                err.to_string().contains("no CA holder is known"),
                "got: {err:#}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_recorded_revocation_applies_at_once_on_commit() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            let own = system::host_identity::machine_id().to_owned();
            let pem = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            let der = pki::parse_cert_chain(&pem).unwrap()[0].as_ref().to_vec();
            let window = pki::leaf::LeafWindow::of_der(&der).unwrap();
            let conn = db::open_default().unwrap();
            crate::trust_registry::grant(&conn, &pki, &own).unwrap();
            crate::trust_registry::record_revocation(
                &conn,
                &pki,
                &own,
                &pki::revocation::Revocation::of_serial(&window),
            )
            .unwrap();
            assert!(pki::revocation::is_revoked(&der));
            assert_eq!(pki::revocation::read_revocations(&pki).len(), 1);
            pki::revocation::install(Vec::new());
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn the_leader_prunes_revocations_whose_leaf_has_expired() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            let conn = db::open_default().unwrap();
            for (id, expires_at) in [("expired", now_secs() - 1), ("live", now_secs() + 3_600)] {
                conn.execute(
                    "INSERT INTO mesh_revocations (id, serial, issued_before, expires_at, signer_id, ca_fp, revoked_at, signature)
                     VALUES (?1, '0a', 1, ?2, 'holder', 'fp', '2026-12-31T00:00:00Z', 'sig')",
                    rusqlite::params![id, expires_at],
                )
                .unwrap();
            }
            sync_revocations(&pki).unwrap();
            let left: Vec<String> = pdb::revocation_entries(&conn)
                .unwrap()
                .into_iter()
                .map(|e| e.id)
                .collect();
            assert_eq!(left, ["live"]);
            pki::revocation::install(Vec::new());
        });
    }

    async fn serve_join_listener(
        listener: tokio::net::TcpListener,
        acceptor: tokio_rustls::TlsAcceptor,
        serve_as: String,
    ) {
        loop {
            let (tcp, peer) = listener.accept().await.unwrap();
            let Ok(tls) = acceptor.accept(tcp).await else {
                continue;
            };
            let sni = tls.get_ref().1.server_name().unwrap_or_default().to_owned();
            if pki::mesh_compat::accepts_bootstrap_sni(&sni) {
                crate::bootstrap::handle_mesh_bootstrap_connection_as(
                    tls,
                    peer,
                    &serve_as,
                    crate::bootstrap::BootstrapSurface::ReEnroll,
                )
                .await
                .unwrap();
            }
        }
    }

    fn offline_member_rejoins<F>(
        offline_secs: i64,
        drive: impl FnOnce(DialPolicy) -> F,
    ) -> Result<()>
    where
        F: Future<Output = Result<()>>,
    {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        with_home_db(dir.path(), async move {
            system::host_identity::init(&home).unwrap();
            apply_schema();
            let own = system::host_identity::machine_id().to_owned();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, &own).unwrap();
            let key = pki::load_or_init_bootstrap_key(&pki).unwrap();
            let fp = pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let acceptor = crate::mesh_listener::build_certless_acceptor(&pki).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let signer = utils::id::new();
            let conn = db::open_default().unwrap();
            for (id, name) in [(&signer, "signer"), (&own, "me")] {
                pdb::upsert_peer(
                    &conn,
                    pdb::PeerEndpoint {
                        peer_id: id,
                        hostname: name,
                        addr: "127.0.0.1",
                        port,
                    },
                    Some(&fp),
                    "",
                )
                .unwrap();
            }
            crate::trust_registry::grant(&conn, &pki, &signer).unwrap();
            conn.execute(
                "UPDATE mesh_peers SET last_seen_at = ?1 WHERE peer_id = ?2",
                rusqlite::params![now_secs() - offline_secs, own],
            )
            .unwrap();
            drop(conn);
            corrupt_leaves(&pki);

            let server = serve_join_listener(listener, acceptor, signer);
            let policy = DialPolicy {
                canonical_port: port,
                exchange_timeout: Duration::from_secs(10),
            };
            let rejoined = tokio::time::timeout(Duration::from_secs(30), async {
                tokio::select! {
                    r = drive(policy) => r,
                    () = server => unreachable!(),
                }
            })
            .await
            .expect("re-enrolment finished");
            rejoined?;
            let client = std::fs::read_to_string(pki::mesh_client_cert_path(&pki)).unwrap();
            let window = pki::leaf::LeafWindow::of_pem(&client)?;
            anyhow::ensure!(window.not_after > now_secs(), "no fresh leaf installed");
            Ok(())
        })
    }

    static E2E_BACKOFF: RenewalBackoff = RenewalBackoff(std::sync::Mutex::new((0, 0)));

    #[serial_test::serial(env)]
    #[test]
    fn an_expired_leaf_re_enrols_automatically() {
        offline_member_rejoins(3_600, refresh_via_peer).unwrap();
    }

    #[serial_test::serial(env)]
    #[test]
    fn a_node_offline_past_twelve_hours_rejoins_without_a_token() {
        offline_member_rejoins(13 * 3_600, |policy| tick(&E2E_BACKOFF, policy)).unwrap();
    }

    fn raise_stale_notification() {
        notifications::dismissable::raise(&RaiseInput {
            key: NOTIFY_KEY.to_owned(),
            source: NOTIFY_SOURCE.to_owned(),
            kind: String::new(),
            subject: String::new(),
            source_ref: None,
            severity: Severity::Warn,
            actionable: true,
            fix: None,
            title: "stale".to_owned(),
            body: None,
            user_id: None,
        })
        .unwrap();
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_dismisses_stale_notification_when_certs_are_fresh() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            pki::init_mesh_ca(&pki_dir(), TEST_CN).unwrap();
            raise_stale_notification();

            rt_now_tick().await.unwrap();

            let n = notifications::dismissable::get(NOTIFY_KEY)
                .unwrap()
                .unwrap();
            assert_eq!(n.state, notifications::dismissable::State::Dismissed);
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_leaves_suppressed_notification_suppressed() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            pki::init_mesh_ca(&pki_dir(), TEST_CN).unwrap();
            raise_stale_notification();
            notifications::dismissable::suppress(NOTIFY_KEY).unwrap();

            rt_now_tick().await.unwrap();

            let n = notifications::dismissable::get(NOTIFY_KEY)
                .unwrap()
                .unwrap();
            assert_eq!(n.state, notifications::dismissable::State::Suppressed);
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_raises_notification_when_a_leaf_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            apply_schema();
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, TEST_CN).unwrap();
            std::fs::remove_file(pki::mesh_ca_key_path(&pki)).unwrap();
            std::fs::remove_file(pki::mesh_client_cert_path(&pki)).unwrap();

            assert!(rt_now_tick().await.is_err());

            let n = notifications::dismissable::get(NOTIFY_KEY)
                .unwrap()
                .expect("renewal notification raised");
            assert_eq!(n.state, notifications::dismissable::State::Active);
            assert!(
                n.body
                    .unwrap_or_default()
                    .contains("client notAfter: unparseable")
            );
        });
    }
}
