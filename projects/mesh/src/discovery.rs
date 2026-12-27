use anyhow::{Context, Result};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub const TXT_VERSION: u8 = 2;
pub const API_VERSION: &str = "1";
pub const SIGNIN_PATH: &str = "/signin";
pub const MESH_NAME_SETTING: &str = "mesh.name";
pub const UNJOINED_STATE: &str = "unjoined";
const STORED_UNJOINED_STATE: &str = "unclaimed";
const MAX_MESH_NAME_LEN: usize = 63;
const MAX_URL_LEN: usize = 200;
const SHA256_HEX_LEN: usize = 64;
const REFRESH_EVERY: Duration = Duration::from_mins(1);
pub const MAX_STATEMENT_AGE_SECS: i64 = 600;
pub const MAX_FUTURE_SKEW_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, utoipa::ToSchema)]
pub struct MeshIdentity {
    pub mesh_id: String,
    pub mesh_fp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, utoipa::ToSchema)]
pub struct DiscoveryFacts {
    pub txtvers: u8,
    pub peer_id: String,
    pub hostname: String,
    pub pubkey_fp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<String>,
    pub endpoints: Vec<ReachableEndpoint>,
    pub fqdn_configured: bool,
    pub signin: String,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshIdentity>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    Fqdn,
    Tailscale,
    Ip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, utoipa::ToSchema)]
pub struct ReachableEndpoint {
    pub kind: EndpointKind,
    pub url: String,
    pub secure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fp: Option<String>,
}

pub const PUBLIC_URL_SETTING: &str = "web.public_url";
pub const MESH_DOCUMENT: &str = "mesh.toml";
const FLEET_ROUTE_SOURCE: &str = "fleet_config";
const MAX_FQDN_LEN: usize = 253;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshDocument {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub public_fqdn: Option<String>,
}

fn valid_fqdn(name: &str) -> bool {
    name.len() <= MAX_FQDN_LEN
        && name.contains('.')
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

impl MeshDocument {
    pub fn parse(source: &str) -> std::result::Result<Self, Vec<String>> {
        let doc: Self =
            toml::from_str(source).map_err(|e| vec![format!("{MESH_DOCUMENT}: {e}")])?;
        let mut errors = Vec::new();
        if doc.name.as_deref().is_some_and(|n| !valid_mesh_name(n)) {
            errors.push(format!(
                "name must be 1-{MAX_MESH_NAME_LEN} printable characters without `=`"
            ));
        }
        if doc.public_fqdn.as_deref().is_some_and(|f| !valid_fqdn(f)) {
            errors.push("public_fqdn must be a fully qualified DNS name".to_owned());
        }
        if errors.is_empty() {
            return Ok(doc);
        }
        Err(errors)
    }
}

#[must_use]
pub fn validate_mesh_document(source: &str) -> Vec<String> {
    MeshDocument::parse(source).err().unwrap_or_default()
}

type MeshDocumentSource = Box<dyn Fn() -> Option<String> + Send + Sync>;

static MESH_DOCUMENT_SOURCE: std::sync::OnceLock<MeshDocumentSource> = std::sync::OnceLock::new();

pub fn set_mesh_document_source(source: MeshDocumentSource) {
    if MESH_DOCUMENT_SOURCE.set(source).is_err() {
        tracing::debug!("[mesh] {MESH_DOCUMENT} source already set");
    }
}

fn applied_mesh_document() -> Option<MeshDocument> {
    let text = MESH_DOCUMENT_SOURCE.get()?()?;
    MeshDocument::parse(&text)
        .inspect_err(|e| tracing::warn!("[mesh] {MESH_DOCUMENT} is invalid: {}", e.join("; ")))
        .ok()
}

fn record_public_fqdn(conn: &db::Conn, doc: Option<&MeshDocument>) -> Result<()> {
    db::host_addressing::clear_host_addressing_by_source(conn, FLEET_ROUTE_SOURCE)?;
    if let Some(fqdn) = doc.and_then(|d| d.public_fqdn.as_deref()) {
        db::host_addressing::set_host_addressing(
            conn,
            utils::route::RouteKind::PublicFqdn.as_str(),
            fqdn,
            FLEET_ROUTE_SOURCE,
        )?;
    }
    Ok(())
}
pub const DISCOVERY_PATH: &str = "/api/discovery";
const MAX_TXT_VALUE_LEN: usize = 255;

const ENDPOINT_ROUTE_ORDER: [(utils::route::RouteKind, EndpointKind); 4] = [
    (utils::route::RouteKind::Fqdn, EndpointKind::Fqdn),
    (
        utils::route::RouteKind::TailscaleFqdn,
        EndpointKind::Tailscale,
    ),
    (utils::route::RouteKind::LanV4, EndpointKind::Ip),
    (utils::route::RouteKind::TailscaleV4, EndpointKind::Ip),
];

fn reachable_endpoints(
    public_url: Option<&str>,
    routes: &utils::route::Routes,
    https_port: u16,
    tls_fp: Option<&str>,
) -> Vec<ReachableEndpoint> {
    let public_fqdn = routes
        .enabled()
        .filter(|r| r.route_kind() == Some(utils::route::RouteKind::PublicFqdn))
        .filter_map(|r| {
            utils::route::Route::new(r.kind.clone(), "https", r.value.clone(), None).url()
        });
    let public_url = public_url
        .map(|u| u.trim().trim_end_matches('/').to_owned())
        .filter(|u| is_web_url(u));
    let mut out: Vec<ReachableEndpoint> = Vec::new();
    for url in public_fqdn.chain(public_url) {
        if !out.iter().any(|e| e.url == url) {
            out.push(ReachableEndpoint {
                kind: EndpointKind::Fqdn,
                secure: url.starts_with("https://"),
                url,
                tls_fp: None,
            });
        }
    }
    for (route_kind, kind) in ENDPOINT_ROUTE_ORDER {
        for route in routes
            .enabled()
            .filter(|r| r.route_kind() == Some(route_kind))
        {
            let direct = utils::route::Route::new(
                route_kind.as_str(),
                "https",
                route.value.clone(),
                Some(https_port),
            );
            if let Some(url) = direct.url()
                && !out.iter().any(|e| e.url == url)
            {
                out.push(ReachableEndpoint {
                    kind,
                    url,
                    secure: false,
                    tls_fp: tls_fp.map(str::to_owned),
                });
            }
        }
    }
    out
}

fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split('/').next()?;
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next();
    }
    authority.split(':').next()
}

fn is_tailnet_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (64..128).contains(&b)
        }
        std::net::IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

impl ReachableEndpoint {
    #[must_use]
    pub fn host(&self) -> Option<&str> {
        url_host(&self.url)
    }

    #[must_use]
    pub fn is_tailnet(&self) -> bool {
        self.kind == EndpointKind::Tailscale
            || self
                .host()
                .and_then(|h| h.parse::<std::net::IpAddr>().ok())
                .is_some_and(is_tailnet_ip)
    }
}

fn lan_endpoints(endpoints: &[ReachableEndpoint]) -> impl Iterator<Item = &ReachableEndpoint> {
    endpoints.iter().filter(|e| !e.is_tailnet())
}

fn endpoint_list_txt(endpoints: &[ReachableEndpoint]) -> Option<String> {
    let mut csv = String::new();
    for e in lan_endpoints(endpoints) {
        let extra = usize::from(!csv.is_empty()) + e.url.len();
        if csv.len() + extra > MAX_TXT_VALUE_LEN - "endpoints=".len() {
            break;
        }
        if !csv.is_empty() {
            csv.push(',');
        }
        csv.push_str(&e.url);
    }
    (!csv.is_empty()).then_some(csv)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiscoveryStatement {
    pub facts: DiscoveryFacts,
    pub issued_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveryProof {
    Member(pki::MemberSignature),
    Bootstrap(pki::BootstrapSignature),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SignedDiscovery {
    pub statement: DiscoveryStatement,
    pub payload: String,
    pub proof: DiscoveryProof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PublicDiscovery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshIdentity>,
    pub api_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<ReachableEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum DiscoveryAnswer {
    Full(Box<SignedDiscovery>),
    Public(PublicDiscovery),
}

impl SignedDiscovery {
    #[must_use]
    pub fn public_view(&self, host: Option<&str>) -> PublicDiscovery {
        let facts = &self.statement.facts;
        PublicDiscovery {
            mesh: facts.mesh.clone(),
            api_version: facts.api_version.clone(),
            endpoint: host.and_then(|h| {
                let h = h.split(':').next().unwrap_or(h);
                facts
                    .endpoints
                    .iter()
                    .find(|e| e.host().is_some_and(|eh| eh.eq_ignore_ascii_case(h)))
                    .cloned()
            }),
        }
    }

    #[must_use]
    pub fn is_public_host(&self, host: &str) -> bool {
        let host = host.split(':').next().unwrap_or(host);
        self.statement
            .facts
            .endpoints
            .iter()
            .filter(|e| e.kind == EndpointKind::Fqdn && e.tls_fp.is_none())
            .any(|e| e.host().is_some_and(|eh| eh.eq_ignore_ascii_case(host)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenConfig {
    pub https_port: u16,
    pub ui: bool,
}

#[derive(Debug, Clone)]
struct LocalView {
    signed: Arc<SignedDiscovery>,
    can_invite: bool,
    endpoints: ListenConfig,
}

static CURRENT: RwLock<Option<LocalView>> = RwLock::new(None);

fn mesh_ca_pem(pki_dir: &Path) -> Option<String> {
    pki::read_pki_file(pki::mesh_ca_cert_path(pki_dir)).ok()
}

fn derived_mesh_id(ca_cert_pem: &str, mesh_fp: &str) -> Result<String> {
    let issued_ms = u64::try_from(pki::cert_summary(ca_cert_pem)?.issued_at)
        .context("mesh CA issued before the epoch")?
        .saturating_mul(1000);
    let digest = utils::hash::sha256_hex(mesh_fp.as_bytes());
    let mut rand = [0u8; 10];
    for (slot, byte) in rand.iter_mut().zip(digest.as_bytes()) {
        *slot = *byte;
    }
    Ok(uuid::Builder::from_unix_timestamp_millis(issued_ms, &rand)
        .into_uuid()
        .to_string())
}

fn stored_mesh_id(conn: &db::Conn) -> Result<Option<String>> {
    Ok(db::mesh::get_mesh_id(conn)?.filter(|id| utils::id::is_valid(id)))
}

fn resolve_mesh_id(
    conn: &db::Conn,
    pki_dir: &Path,
    ca_cert_pem: &str,
    mesh_fp: &str,
) -> Result<String> {
    if let Some(id) = stored_mesh_id(conn)? {
        return Ok(id);
    }
    let id = derived_mesh_id(ca_cert_pem, mesh_fp)?;
    if pki::has_mesh_ca_key(pki_dir) {
        db::mesh::set_mesh_id(conn, &id)?;
        tracing::info!(mesh_id = %id, "[mesh] minted the mesh id from the mesh CA");
    }
    Ok(id)
}

pub fn mesh_id_for_invite(conn: &db::Conn, pki_dir: &Path) -> Result<String> {
    let ca_cert_pem = mesh_ca_pem(pki_dir).context("this host has no mesh CA")?;
    let mesh_fp = pki::mesh_ca_pin(&ca_cert_pem)?;
    resolve_mesh_id(conn, pki_dir, &ca_cert_pem, &mesh_fp)
}

pub fn adopt_mesh_identity(pki_dir: &Path, theirs: &MeshIdentity) -> Result<bool> {
    let Some(ca_cert_pem) = mesh_ca_pem(pki_dir) else {
        return Ok(false);
    };
    if pki::mesh_ca_pin(&ca_cert_pem)? != theirs.mesh_fp || !utils::id::is_valid(&theirs.mesh_id) {
        return Ok(false);
    }
    let changed = db::pool::with_pooled_or_open(|conn| {
        let adopt_id = stored_mesh_id(conn)?.is_none();
        if adopt_id {
            db::mesh::set_mesh_id(conn, &theirs.mesh_id)?;
        }
        let name = theirs
            .mesh_name
            .as_deref()
            .filter(|n| valid_mesh_name(n))
            .filter(|_| matches!(db::settings::get(conn, MESH_NAME_SETTING), Ok(None)));
        if let Some(name) = name {
            db::settings::set(conn, MESH_NAME_SETTING, name)?;
        }
        Ok(adopt_id || name.is_some())
    })?;
    if changed && let Some(endpoints) = read_view().map(|v| v.endpoints) {
        refresh(pki_dir, endpoints)?;
    }
    Ok(changed)
}

fn valid_mesh_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_MESH_NAME_LEN
        && name.chars().all(|c| !c.is_control() && c != '=')
}

fn local_mesh(
    conn: &db::Conn,
    pki_dir: &Path,
    document: Option<&MeshDocument>,
) -> Result<Option<MeshIdentity>> {
    let Some(ca_cert_pem) = mesh_ca_pem(pki_dir) else {
        return Ok(None);
    };
    let mesh_fp = pki::mesh_ca_pin(&ca_cert_pem)?;
    Ok(Some(MeshIdentity {
        mesh_id: resolve_mesh_id(conn, pki_dir, &ca_cert_pem, &mesh_fp)?,
        mesh_fp,
        mesh_name: match document.and_then(|d| d.name.clone()) {
            Some(name) => Some(name),
            None => db::settings::get(conn, MESH_NAME_SETTING)?.filter(|n| valid_mesh_name(n)),
        },
    }))
}

pub fn local_facts(pki_dir: &Path, endpoints: ListenConfig) -> Result<DiscoveryFacts> {
    let signing = pki::load_or_init_bootstrap_key(pki_dir)?;
    let hostname = system::host_identity::hostname().to_owned();
    let tls_fp = pki::read_pki_file(pki::server_cert_path(pki_dir))
        .ok()
        .and_then(|pem| pki::spki_sha256(&pem).ok());
    let document = applied_mesh_document();
    let (mesh, public_url, routes) = db::pool::with_pooled_or_open(|conn| {
        record_public_fqdn(conn, document.as_ref())?;
        let routes: utils::route::Routes = db::host_addressing::list_host_addressing(conn)?
            .iter()
            .map(utils::route::Route::from)
            .collect();
        Ok((
            local_mesh(conn, pki_dir, document.as_ref())?,
            db::settings::get(conn, PUBLIC_URL_SETTING)?,
            routes,
        ))
    })?;
    let reachable = reachable_endpoints(
        public_url.as_deref(),
        &routes,
        endpoints.https_port,
        tls_fp.as_deref(),
    );
    let api = lan_endpoints(&reachable).next().map(|e| e.url.clone());
    Ok(DiscoveryFacts {
        txtvers: TXT_VERSION,
        peer_id: system::host_identity::machine_id().to_owned(),
        pubkey_fp: pki::bootstrap_pubkey_fingerprint(&signing.verifying_key()),
        ui: api.clone().filter(|_| endpoints.ui),
        api,
        fqdn_configured: reachable.iter().any(|e| e.kind == EndpointKind::Fqdn),
        endpoints: reachable,
        hostname,
        signin: SIGNIN_PATH.to_owned(),
        api_version: API_VERSION.to_owned(),
        tls_fp,
        mesh,
    })
}

#[must_use]
pub fn local_can_invite(pki_dir: &Path) -> bool {
    pki::has_mesh_ca_key(pki_dir)
        && db::pool::with_pooled_or_open(db::mesh::get_secure).unwrap_or(false)
}

impl DiscoveryFacts {
    #[must_use]
    pub fn txt_properties(&self) -> Vec<(&'static str, String)> {
        let mut props = vec![
            ("txtvers", self.txtvers.to_string()),
            ("peer_id", self.peer_id.clone()),
            ("pubkey_fp", self.pubkey_fp.clone()),
            ("signin", self.signin.clone()),
            ("discovery", DISCOVERY_PATH.to_owned()),
            ("api_version", self.api_version.clone()),
        ];
        if let Some(api) = &self.api {
            props.push(("api", api.clone()));
        }
        if let Some(list) = endpoint_list_txt(&self.endpoints) {
            props.push(("endpoints", list));
        }
        if let Some(ui) = &self.ui {
            props.push(("ui", ui.clone()));
        }
        if let Some(tls_fp) = &self.tls_fp {
            props.push(("tls_fp", tls_fp.clone()));
        }
        match &self.mesh {
            Some(mesh) => {
                props.push(("state", format!("mesh:{}", mesh.mesh_id)));
                props.push(("mesh_id", mesh.mesh_id.clone()));
                props.push(("mesh_fp", mesh.mesh_fp.clone()));
                if let Some(name) = &mesh.mesh_name {
                    props.push(("mesh_name", name.clone()));
                }
            }
            None => props.push(("state", UNJOINED_STATE.to_owned())),
        }
        props
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedAdvert {
    pub state: String,
    pub mesh_id: Option<String>,
    pub mesh_fp: Option<String>,
    pub mesh_name: Option<String>,
    pub api: Option<String>,
    pub tls_fp: Option<String>,
    pub endpoints: Vec<String>,
}

impl ParsedAdvert {
    #[must_use]
    pub fn as_db(&self) -> db::mesh::DiscoveredAdvert<'_> {
        db::mesh::DiscoveredAdvert {
            mesh_id: self.mesh_id.as_deref(),
            mesh_fp: self.mesh_fp.as_deref(),
            mesh_name: self.mesh_name.as_deref(),
            api: self.api.as_deref(),
            tls_fp: self.tls_fp.as_deref(),
            state: Some(&self.state),
        }
    }

    #[must_use]
    pub fn fetch_url(&self, addr: &str) -> Option<String> {
        self.endpoints
            .iter()
            .find(|u| url_host(u) == Some(addr))
            .or_else(|| self.endpoints.first())
            .or(self.api.as_ref())
            .cloned()
    }

    #[must_use]
    pub fn claim(&self, pubkey_fp: &str) -> NeighbourClaim {
        NeighbourClaim {
            pubkey_fp: pubkey_fp.to_owned(),
            mesh_id: self.mesh_id.clone(),
            mesh_fp: self.mesh_fp.clone(),
        }
    }
}

fn is_sha256_hex(v: &str) -> bool {
    v.len() == SHA256_HEX_LEN && v.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_web_url(v: &str) -> bool {
    v.len() <= MAX_URL_LEN
        && v.strip_prefix("https://")
            .or_else(|| v.strip_prefix("http://"))
            .is_some_and(|rest| !rest.is_empty())
        && v.chars().all(|c| c.is_ascii_graphic() && c != ',')
}

#[must_use]
pub fn parse_advert<'a>(get: impl Fn(&str) -> Option<&'a str>) -> ParsedAdvert {
    let raw_state = get("state").unwrap_or(STORED_UNJOINED_STATE);
    let unjoined = raw_state == UNJOINED_STATE || raw_state == STORED_UNJOINED_STATE;
    let field = |key: &str, ok: fn(&str) -> bool| get(key).filter(|v| ok(v)).map(str::to_owned);
    let api = field("api", is_web_url);
    let tls_fp = field("tls_fp", is_sha256_hex);
    let endpoints: Vec<String> = get("endpoints").map_or_else(Vec::new, |csv| {
        csv.split(',')
            .filter(|u| is_web_url(u))
            .map(str::to_owned)
            .collect()
    });
    if unjoined {
        return ParsedAdvert {
            state: STORED_UNJOINED_STATE.to_owned(),
            api,
            tls_fp,
            endpoints,
            ..ParsedAdvert::default()
        };
    }
    let mesh_id = field("mesh_id", utils::id::is_valid).or_else(|| {
        raw_state
            .strip_prefix("mesh:")
            .filter(|id| utils::id::is_valid(id))
            .map(str::to_owned)
    });
    ParsedAdvert {
        state: raw_state.to_owned(),
        mesh_id,
        mesh_fp: field("mesh_fp", is_sha256_hex),
        mesh_name: field("mesh_name", valid_mesh_name),
        api,
        tls_fp,
        endpoints,
    }
}

fn sign(pki_dir: &Path, facts: DiscoveryFacts) -> Result<SignedDiscovery> {
    let statement = DiscoveryStatement {
        facts,
        issued_at: utils::time::now_secs_since_epoch(),
    };
    let payload = serde_json::to_string(&statement).context("serialize discovery statement")?;
    let proof = if statement.facts.mesh.is_some() {
        DiscoveryProof::Member(pki::sign_as_member(pki_dir, payload.as_bytes())?)
    } else {
        DiscoveryProof::Bootstrap(pki::sign_as_bootstrap(pki_dir, payload.as_bytes())?)
    };
    Ok(SignedDiscovery {
        statement,
        payload,
        proof,
    })
}

pub fn verify(signed: &SignedDiscovery) -> Result<DiscoveryStatement> {
    verify_at(signed, utils::time::now_secs_since_epoch())
}

pub fn verify_at(signed: &SignedDiscovery, now: i64) -> Result<DiscoveryStatement> {
    let statement: DiscoveryStatement =
        serde_json::from_str(&signed.payload).context("parse discovery payload")?;
    anyhow::ensure!(
        statement.issued_at >= now - MAX_STATEMENT_AGE_SECS,
        "the discovery statement is older than {MAX_STATEMENT_AGE_SECS}s"
    );
    anyhow::ensure!(
        statement.issued_at <= now + MAX_FUTURE_SKEW_SECS,
        "the discovery statement is dated in the future"
    );
    let message = signed.payload.as_bytes();
    match (&statement.facts.mesh, &signed.proof) {
        (Some(mesh), DiscoveryProof::Member(proof)) => {
            anyhow::ensure!(
                pki::mesh_ca_pin(&proof.mesh_ca_cert_pem)? == mesh.mesh_fp,
                "the proof's mesh CA does not match the advertised mesh_fp"
            );
            pki::verify_member_signature(&statement.facts.peer_id, proof, message)?;
        }
        (None, DiscoveryProof::Bootstrap(proof)) => {
            pki::verify_bootstrap_signature(&statement.facts.pubkey_fp, proof, message)?;
        }
        (Some(_), DiscoveryProof::Bootstrap(_)) => {
            anyhow::bail!("a mesh member's statement must carry a member proof")
        }
        (None, DiscoveryProof::Member(_)) => {
            anyhow::bail!("an unjoined statement must carry a bootstrap proof")
        }
    }
    Ok(statement)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourClaim {
    pub pubkey_fp: String,
    pub mesh_id: Option<String>,
    pub mesh_fp: Option<String>,
}

impl NeighbourClaim {
    fn matches(&self, facts: &DiscoveryFacts) -> bool {
        facts.pubkey_fp == self.pubkey_fp
            && facts.mesh.as_ref().map(|m| m.mesh_id.as_str()) == self.mesh_id.as_deref()
            && facts.mesh.as_ref().map(|m| m.mesh_fp.as_str()) == self.mesh_fp.as_deref()
    }
}

pub fn confirm_claim(
    answer: &DiscoveryAnswer,
    claim: &NeighbourClaim,
) -> Result<DiscoveryStatement> {
    let DiscoveryAnswer::Full(signed) = answer else {
        anyhow::bail!("the neighbour answered with its public view only");
    };
    let statement = verify(signed)?;
    anyhow::ensure!(
        claim.matches(&statement.facts),
        "the signed statement does not match the mDNS advert"
    );
    Ok(statement)
}

const VERIFY_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn verify_neighbour(url: String, claim: NeighbourClaim) -> Result<DiscoveryStatement> {
    let answer: DiscoveryAnswer = net::http::shared()
        .get(format!("{}{DISCOVERY_PATH}", url.trim_end_matches('/')))
        .insecure(true)
        .timeout(VERIFY_FETCH_TIMEOUT)
        .max_attempts(1)
        .send()
        .await?
        .json()?;
    let statement = confirm_claim(&answer, &claim)?;
    let own = own_mesh();
    db::pool::Db::process()
        .write_async(move |conn| {
            db::mesh::mark_discovery_verified(conn, &claim.pubkey_fp)?;
            if let (Some(mesh_id), Some(mesh_fp)) = (&claim.mesh_id, &claim.mesh_fp)
                && is_foreign(own.as_ref(), mesh_id, mesh_fp)
            {
                db::mesh::upsert_foreign_mesh(
                    conn,
                    db::mesh::SeenForeignMesh {
                        mesh_id,
                        mesh_fp,
                        mesh_name: statement_mesh_name(&statement),
                        verified: true,
                    },
                )?;
            }
            Ok(statement)
        })
        .await
}

fn statement_mesh_name(statement: &DiscoveryStatement) -> Option<&str> {
    statement.facts.mesh.as_ref()?.mesh_name.as_deref()
}

pub fn refresh(pki_dir: &Path, endpoints: ListenConfig) -> Result<DiscoveryFacts> {
    let facts = local_facts(pki_dir, endpoints)?;
    let signed = Arc::new(sign(pki_dir, facts.clone())?);
    let can_invite = local_can_invite(pki_dir);
    let previous = CURRENT
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(LocalView {
            signed,
            can_invite,
            endpoints,
        });
    if previous.is_some_and(|p| p.signed.statement.facts != facts || p.can_invite != can_invite) {
        crate::mdns::republish(&facts, can_invite);
    }
    Ok(facts)
}

#[must_use]
pub fn current() -> Option<Arc<SignedDiscovery>> {
    read_view().map(|v| v.signed)
}

fn read_view() -> Option<LocalView> {
    CURRENT
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[must_use]
pub fn spawn_refresher(pki_dir: PathBuf, endpoints: ListenConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REFRESH_EVERY);
        tick.tick().await;
        loop {
            tick.tick().await;
            let dir = pki_dir.clone();
            match tokio::task::spawn_blocking(move || refresh(&dir, endpoints)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::warn!("[mesh] discovery refresh failed: {e:#}"),
                Err(e) => tracing::warn!("[mesh] discovery refresh panicked: {e}"),
            }
        }
    })
}

#[must_use]
pub fn is_foreign(own: Option<&MeshIdentity>, mesh_id: &str, mesh_fp: &str) -> bool {
    own.is_none_or(|own| own.mesh_id != mesh_id || own.mesh_fp != mesh_fp)
}

#[must_use]
pub fn own_mesh() -> Option<MeshIdentity> {
    read_view().and_then(|v| v.signed.statement.facts.mesh.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NeighbourKind {
    Unjoined,
    ForeignMember,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForeignMeshRecord {
    pub id: String,
    pub mesh_id: String,
    pub mesh_fp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_name: Option<String>,
    #[schemars(
        description = "True once a member's signed discovery statement chained to this mesh."
    )]
    pub verified: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Neighbour {
    pub kind: NeighbourKind,
    #[schemars(description = "The UUIDv7 this host minted for the instance when it first saw it.")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The `id` of the foreign mesh record this member belongs to.")]
    pub foreign_mesh_id: Option<String>,
    #[schemars(
        description = "True for an unjoined instance this host could invite. Foreign members are shown only; they are never offered or joined."
    )]
    pub can_offer_invite: bool,
    #[schemars(
        description = "False until this host fetched the instance's `/api/discovery` and its signed statement matched the mDNS advert."
    )]
    pub verified: bool,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NeighboursOutput {
    pub neighbours: Vec<Neighbour>,
    pub foreign_meshes: Vec<ForeignMeshRecord>,
}

pub fn neighbours(
    conn: &db::Conn,
    own: Option<&MeshIdentity>,
    can_invite: bool,
) -> Result<NeighboursOutput> {
    let foreign: Vec<ForeignMeshRecord> = db::mesh::list_foreign_meshes(conn)?
        .into_iter()
        .map(|m| ForeignMeshRecord {
            id: m.id,
            mesh_id: m.mesh_id,
            mesh_fp: m.mesh_fp,
            mesh_name: m.mesh_name,
            verified: m.verified,
            first_seen_at: m.first_seen_at,
            last_seen_at: m.last_seen_at,
        })
        .collect();
    let neighbours = db::mesh::list_neighbour_rows(conn)?
        .into_iter()
        .filter_map(|row| {
            let (kind, foreign_mesh_id) = if row.state == STORED_UNJOINED_STATE {
                (NeighbourKind::Unjoined, None)
            } else {
                let (mesh_id, mesh_fp) = (row.mesh_id.as_deref()?, row.mesh_fp.as_deref()?);
                if !is_foreign(own, mesh_id, mesh_fp) {
                    return None;
                }
                let record = foreign
                    .iter()
                    .find(|m| m.mesh_id == mesh_id && m.mesh_fp == mesh_fp)
                    .map(|m| m.id.clone());
                (NeighbourKind::ForeignMember, record)
            };
            Some(Neighbour {
                can_offer_invite: kind == NeighbourKind::Unjoined && can_invite && row.verified,
                verified: row.verified,
                kind,
                id: row.candidate_id,
                peer_id: row.peer_id,
                hostname: row.hostname,
                addr: row.addr,
                port: row.port,
                api: row.api,
                tls_fp: row.tls_fp,
                foreign_mesh_id,
                last_seen_at: row.last_seen_at,
            })
        })
        .collect();
    Ok(NeighboursOutput {
        neighbours,
        foreign_meshes: foreign,
    })
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct NeighbourListArgs {}

#[orca_tool(
    id = "019f5a3c-7e21-7c4a-9d1e-6b3f0a2c8e51",
    domain = "system.mesh.neighbour",
    verb = "list",
    role = "admin",
    description = "orca instances this host sees over mDNS that are not in its mesh: unjoined instances (offer an invite) and members of foreign meshes (shown only, never joined). Foreign meshes are keyed by mesh_id + mesh_fp, never by name."
)]
async fn neighbour_list(
    _args: NeighbourListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<NeighboursOutput> {
    let view = read_view();
    let own = view
        .as_ref()
        .and_then(|v| v.signed.statement.facts.mesh.clone());
    let can_invite = view.is_some_and(|v| v.can_invite);
    db::pool::Db::process()
        .read_async(move |conn| neighbours(conn, own.as_ref(), can_invite))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_FP: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const MESH: &str = "019e7105-0000-7000-8000-0000000f0001";

    fn facts(mesh: Option<MeshIdentity>) -> DiscoveryFacts {
        DiscoveryFacts {
            txtvers: TXT_VERSION,
            peer_id: "member-a".into(),
            hostname: "h".into(),
            pubkey_fp: "pk".into(),
            api: Some("https://mint.example.net".into()),
            ui: None,
            endpoints: vec![],
            fqdn_configured: true,
            signin: SIGNIN_PATH.into(),
            api_version: API_VERSION.into(),
            tls_fp: Some(FP.into()),
            mesh,
        }
    }

    fn lookup<'a>(props: &'a [(&'static str, String)]) -> impl Fn(&str) -> Option<&'a str> {
        move |k| {
            props
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        }
    }

    #[test]
    fn an_unjoined_advert_carries_no_mesh_fields() {
        let props = facts(None).txt_properties();
        assert!(props.contains(&("state", UNJOINED_STATE.to_owned())));
        assert!(props.iter().all(|(k, _)| !k.starts_with("mesh_")));
        let parsed = parse_advert(lookup(&props));
        assert_eq!(parsed.state, STORED_UNJOINED_STATE);
        assert_eq!(parsed.mesh_id, None);
        assert_eq!(parsed.tls_fp.as_deref(), Some(FP));
    }

    #[test]
    fn a_member_advert_round_trips_its_mesh_identity() {
        let mesh = MeshIdentity {
            mesh_id: MESH.into(),
            mesh_fp: FP.into(),
            mesh_name: Some("home".into()),
        };
        let props = facts(Some(mesh)).txt_properties();
        let parsed = parse_advert(lookup(&props));
        assert_eq!(parsed.state, format!("mesh:{MESH}"));
        assert_eq!(parsed.mesh_id.as_deref(), Some(MESH));
        assert_eq!(parsed.mesh_fp.as_deref(), Some(FP));
        assert_eq!(parsed.mesh_name.as_deref(), Some("home"));
    }

    #[test]
    fn malformed_advert_fields_are_dropped() {
        let props = vec![
            ("state", "mesh:not-a-uuid".to_owned()),
            ("mesh_fp", "short".to_owned()),
            ("api", "ftp://plain".to_owned()),
            ("tls_fp", "zz".to_owned()),
            ("mesh_name", "a\u{7}b".to_owned()),
        ];
        let parsed = parse_advert(lookup(&props));
        assert_eq!(parsed.mesh_id, None);
        assert_eq!(parsed.mesh_fp, None);
        assert_eq!(parsed.api, None);
        assert_eq!(parsed.tls_fp, None);
        assert_eq!(parsed.mesh_name, None);
    }

    #[test]
    fn same_id_with_another_fingerprint_is_foreign() {
        let own = MeshIdentity {
            mesh_id: MESH.into(),
            mesh_fp: FP.into(),
            mesh_name: None,
        };
        assert!(!is_foreign(Some(&own), MESH, FP));
        assert!(is_foreign(Some(&own), MESH, OTHER_FP));
        assert!(is_foreign(None, MESH, FP));
    }

    #[test]
    fn a_signed_member_statement_verifies_and_a_tampered_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(dir.path(), "member-a").unwrap();
        let ca = std::fs::read_to_string(pki::mesh_ca_cert_path(dir.path())).unwrap();
        let mesh = MeshIdentity {
            mesh_id: MESH.into(),
            mesh_fp: pki::mesh_ca_pin(&ca).unwrap(),
            mesh_name: None,
        };
        let signed = sign(dir.path(), facts(Some(mesh))).unwrap();
        assert_eq!(verify(&signed).unwrap(), signed.statement);

        let mut tampered = signed.clone();
        tampered.payload = tampered.payload.replace("member-a", "member-b");
        assert!(verify(&tampered).is_err());

        let mut downgraded = signed.clone();
        downgraded.proof =
            DiscoveryProof::Bootstrap(pki::sign_as_bootstrap(dir.path(), b"x").unwrap());
        assert!(verify(&downgraded).is_err());

        let now = signed.statement.issued_at;
        assert!(verify_at(&signed, now + MAX_STATEMENT_AGE_SECS + 1).is_err());
        assert!(verify_at(&signed, now - MAX_FUTURE_SKEW_SECS - 1).is_err());
        verify_at(&signed, now + MAX_STATEMENT_AGE_SECS).unwrap();
    }

    fn unjoined_facts(dir: &Path) -> DiscoveryFacts {
        let key = pki::load_or_init_bootstrap_key(dir).unwrap();
        DiscoveryFacts {
            pubkey_fp: pki::bootstrap_pubkey_fingerprint(&key.verifying_key()),
            ..facts(None)
        }
    }

    #[test]
    fn an_unjoined_statement_is_signed_by_its_bootstrap_key() {
        let dir = tempfile::tempdir().unwrap();
        let signed = sign(dir.path(), unjoined_facts(dir.path())).unwrap();
        assert!(matches!(signed.proof, DiscoveryProof::Bootstrap(_)));
        verify(&signed).unwrap();

        let other = tempfile::tempdir().unwrap();
        let mut forged = signed.clone();
        forged.proof = DiscoveryProof::Bootstrap(
            pki::sign_as_bootstrap(other.path(), signed.payload.as_bytes()).unwrap(),
        );
        assert!(
            verify(&forged).is_err(),
            "another key cannot claim this pubkey_fp"
        );
    }

    #[test]
    fn a_claim_is_confirmed_only_by_a_matching_full_statement() {
        let dir = tempfile::tempdir().unwrap();
        let facts = unjoined_facts(dir.path());
        let signed = sign(dir.path(), facts.clone()).unwrap();
        let claim = NeighbourClaim {
            pubkey_fp: facts.pubkey_fp,
            mesh_id: None,
            mesh_fp: None,
        };
        confirm_claim(&DiscoveryAnswer::Full(Box::new(signed.clone())), &claim).unwrap();
        let lying = NeighbourClaim {
            mesh_id: Some(MESH.into()),
            mesh_fp: Some(FP.into()),
            ..claim.clone()
        };
        assert!(confirm_claim(&DiscoveryAnswer::Full(Box::new(signed.clone())), &lying).is_err());
        let public = DiscoveryAnswer::Public(signed.public_view(None));
        assert!(confirm_claim(&public, &claim).is_err());
    }

    #[test]
    fn the_public_view_names_only_the_mesh_and_the_arrival_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = unjoined_facts(dir.path());
        let ep = |kind, url: &str, tls: bool| ReachableEndpoint {
            kind,
            url: url.into(),
            secure: !tls,
            tls_fp: tls.then(|| FP.to_owned()),
        };
        f.endpoints = vec![
            ep(EndpointKind::Fqdn, "https://orca.example.net", false),
            ep(
                EndpointKind::Tailscale,
                "https://mint.tail0000.ts.net:12001",
                true,
            ),
            ep(EndpointKind::Ip, "https://192.0.2.10:12001", true),
        ];
        let signed = sign(dir.path(), f).unwrap();
        let public = signed.public_view(Some("orca.example.net"));
        assert_eq!(
            public.endpoint.as_ref().unwrap().url,
            "https://orca.example.net"
        );
        assert!(
            signed
                .public_view(Some("unknown.example"))
                .endpoint
                .is_none()
        );
        assert!(signed.is_public_host("orca.example.net:443"));
        assert!(!signed.is_public_host("192.0.2.10"));
        let json = serde_json::to_string(&DiscoveryAnswer::Public(public)).unwrap();
        assert!(
            !json.contains("192.0.2.10") && !json.contains("ts.net"),
            "{json}"
        );
    }

    #[test]
    fn the_txt_never_carries_tailnet_addresses() {
        let mut f = facts(None);
        f.api = None;
        f.endpoints = vec![
            ReachableEndpoint {
                kind: EndpointKind::Tailscale,
                url: "https://mint.tail0000.ts.net:12001".into(),
                secure: false,
                tls_fp: None,
            },
            ReachableEndpoint {
                kind: EndpointKind::Ip,
                url: "https://100.64.0.9:12001".into(),
                secure: false,
                tls_fp: None,
            },
            ReachableEndpoint {
                kind: EndpointKind::Ip,
                url: "https://192.0.2.10:12001".into(),
                secure: false,
                tls_fp: None,
            },
        ];
        let txt = f.txt_properties();
        let all: String = txt
            .iter()
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!all.contains("ts.net") && !all.contains("100.64."), "{all}");
        assert!(all.contains("192.0.2.10"));
    }

    #[test]
    fn the_derived_mesh_id_is_a_stable_uuidv7() {
        let dir = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(dir.path(), "h").unwrap();
        let ca = std::fs::read_to_string(pki::mesh_ca_cert_path(dir.path())).unwrap();
        let fp = pki::mesh_ca_pin(&ca).unwrap();
        let id = derived_mesh_id(&ca, &fp).unwrap();
        assert!(utils::id::is_uuidv7(&id), "{id}");
        assert_eq!(id, derived_mesh_id(&ca, &fp).unwrap());
    }

    fn seed(conn: &db::Conn, pubkey_fp: &str, state: &str, advert: db::mesh::DiscoveredAdvert<'_>) {
        db::mesh::upsert_discovery(
            conn,
            db::mesh::DiscoveredPeer {
                pubkey_fp,
                peer_id: None,
                hostname: pubkey_fp,
                addr: "10.0.0.9",
                port: 12002,
                state,
                can_invite: false,
            },
        )
        .unwrap();
        db::mesh::set_discovery_advert(conn, pubkey_fp, advert).unwrap();
    }

    #[test]
    fn neighbours_list_unjoined_and_foreign_but_never_our_own_mesh() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        let own = MeshIdentity {
            mesh_id: MESH.into(),
            mesh_fp: FP.into(),
            mesh_name: None,
        };
        seed(
            &conn,
            "new",
            STORED_UNJOINED_STATE,
            db::mesh::DiscoveredAdvert::default(),
        );
        seed(
            &conn,
            "unverified",
            STORED_UNJOINED_STATE,
            db::mesh::DiscoveredAdvert::default(),
        );
        db::mesh::mark_discovery_verified(&conn, "new").unwrap();
        let ours = db::mesh::DiscoveredAdvert {
            mesh_id: Some(MESH),
            mesh_fp: Some(FP),
            ..Default::default()
        };
        seed(&conn, "ours", "mesh:x", ours);
        let theirs = db::mesh::DiscoveredAdvert {
            mesh_id: Some(MESH),
            mesh_fp: Some(OTHER_FP),
            ..Default::default()
        };
        seed(&conn, "theirs", "mesh:x", theirs);
        seed(
            &conn,
            "legacy",
            "mesh:x",
            db::mesh::DiscoveredAdvert::default(),
        );
        db::mesh::upsert_foreign_mesh(
            &conn,
            db::mesh::SeenForeignMesh {
                mesh_id: MESH,
                mesh_fp: OTHER_FP,
                mesh_name: None,
                verified: false,
            },
        )
        .unwrap();

        let out = neighbours(&conn, Some(&own), true).unwrap();
        let by_host = |h: &str| out.neighbours.iter().find(|n| n.hostname == h);
        assert_eq!(out.neighbours.len(), 3, "{out:?}");
        let new = by_host("new").unwrap();
        assert_eq!(new.kind, NeighbourKind::Unjoined);
        assert!(new.can_offer_invite);
        let unverified = by_host("unverified").unwrap();
        assert!(!unverified.verified && !unverified.can_offer_invite);
        let foreign = by_host("theirs").unwrap();
        assert_eq!(foreign.kind, NeighbourKind::ForeignMember);
        assert!(!foreign.can_offer_invite);
        assert_eq!(
            foreign.foreign_mesh_id.as_ref(),
            Some(&out.foreign_meshes[0].id)
        );
    }

    fn route(kind: &str, value: &str) -> utils::route::Route {
        utils::route::Route::learned(kind, value, "autodetect", 0)
    }

    #[test]
    fn endpoints_rank_fqdn_then_tailnet_name_then_lan_then_tailnet_ip() {
        let routes: utils::route::Routes = [
            route("public_fqdn", "orca.example.net"),
            route("tailscale_v4", "100.64.0.9"),
            route("lan_v4", "192.0.2.10"),
            route("tailscale_fqdn", "mint.tail0000.ts.net"),
            route("fqdn", "mint.example.net"),
            route("display_name", "mint"),
        ]
        .into_iter()
        .collect();
        let eps = reachable_endpoints(Some("https://web.example.net/"), &routes, 12001, Some(FP));
        let urls: Vec<&str> = eps.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://orca.example.net",
                "https://web.example.net",
                "https://mint.example.net:12001",
                "https://mint.tail0000.ts.net:12001",
                "https://192.0.2.10:12001",
                "https://100.64.0.9:12001",
            ]
        );
        assert!(eps[0].secure && eps[0].tls_fp.is_none());
        assert!(!eps[2].secure);
        assert_eq!(eps[2].tls_fp.as_deref(), Some(FP));
        assert_eq!(eps[3].kind, EndpointKind::Tailscale);
        assert_eq!(eps[5].kind, EndpointKind::Ip);
    }

    #[test]
    fn no_configured_name_leaves_only_ip_endpoints() {
        let routes: utils::route::Routes = std::iter::once(route("lan_v4", "192.0.2.10")).collect();
        let eps = reachable_endpoints(None, &routes, 12001, None);
        assert!(eps.iter().all(|e| e.kind == EndpointKind::Ip));
    }

    #[test]
    fn the_txt_endpoint_list_fits_one_txt_value() {
        let eps: Vec<ReachableEndpoint> = (0..20)
            .map(|i| ReachableEndpoint {
                kind: EndpointKind::Ip,
                url: format!("https://192.0.2.{i}:12001"),
                secure: false,
                tls_fp: None,
            })
            .collect();
        let list = endpoint_list_txt(&eps).unwrap();
        assert!(
            list.len() + "endpoints=".len() <= MAX_TXT_VALUE_LEN,
            "{}",
            list.len()
        );
        assert!(list.starts_with("https://192.0.2.0:12001,"));
    }

    #[test]
    fn the_mesh_document_validates_its_name_and_public_fqdn() {
        let doc =
            MeshDocument::parse("name = \"home\"\npublic_fqdn = \"orca.example.net\"\n").unwrap();
        assert_eq!(doc.public_fqdn.as_deref(), Some("orca.example.net"));
        assert_eq!(
            validate_mesh_document("public_fqdn = \"not a name\"").len(),
            1
        );
        assert_eq!(validate_mesh_document("other = 1").len(), 1);
    }

    #[test]
    fn the_fetch_url_prefers_the_endpoint_on_the_seen_address() {
        let props = vec![
            ("state", UNJOINED_STATE.to_owned()),
            ("api", "https://orca.example.net".to_owned()),
            (
                "endpoints",
                "https://orca.example.net,https://192.0.2.10:12001".to_owned(),
            ),
        ];
        let parsed = parse_advert(lookup(&props));
        assert_eq!(
            parsed.fetch_url("192.0.2.10").as_deref(),
            Some("https://192.0.2.10:12001")
        );
        assert_eq!(
            parsed.fetch_url("192.0.2.99").as_deref(),
            Some("https://orca.example.net")
        );
    }
}
