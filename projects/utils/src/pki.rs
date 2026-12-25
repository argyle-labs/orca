//! PKI: CA generation, node cert issuance, and cert/key loading.
//!
//! All material lives under `~/.orca/pki/`:
//!   ca.cert.pem / ca.key.pem          — root CA (generated once by `orca pki ca-init`)
//!   server/node.cert.pem / node.key.pem — server cert (generated alongside the CA)
//!   plugins/<id>/node.cert.pem / node.key.pem — per-plugin cert
//!
//! Server cert DNS SAN: `core.orca.local`, `localhost`, `127.0.0.1`, `::1`
//! Plugin cert DNS SAN: `<plugin-id>.plugin.orca.local`

use anyhow::{Context, Result};
use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair,
    KeyPair as _,
};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, DnValue,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyIdMethod, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
    PKCS_ECDSA_P384_SHA384, PKCS_ED25519, PublicKeyData, SanType, SerialNumber, SignatureAlgorithm,
    SigningKey,
};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use x509_cert::Certificate;
use x509_cert::der::{Decode, Encode};
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{KeyUsage, SubjectAltName, SubjectKeyIdentifier};
use x509_cert::name::Name;
use x509_cert::time::Time;
use zeroize::Zeroizing;

// ── Algorithm + validity policy ──────────────────────────────────────────────
//
// Every X.509 keypair in orca is Ed25519 (rcgen::PKCS_ED25519). Ed25519 is the
// modern default for TLS 1.3-only fleets: 32-byte keys, 64-byte sigs, fast,
// constant-time, no nonce reuse footguns, and the algorithm carries SHA-512
// internally so we don't pick a hash separately.
//
// Validity windows are pinned explicitly so a future rcgen-default change
// can't silently shorten/lengthen them under us. Short windows + auto-rotation
// (see super::cert_rotation in the server crate) are the security posture:
// a stolen leaf cert is useful for at most PEER_VALIDITY_DAYS.
pub const CA_VALIDITY_DAYS: i64 = 365;
pub const PEER_VALIDITY_DAYS: i64 = 30;
/// Refresh peer certs this many days before expiry. Wide enough to absorb
/// a few missed rotations if the daemon was down.
pub const PEER_REFRESH_THRESHOLD_DAYS: i64 = 7;
/// Bootstrap TLS cert sits on the host's long-lived identity key (mDNS-pinned
/// by every peer), so rotation = re-pair. Keep it long; it's not a leaf in
/// the same sense as the peer certs.
pub const BOOTSTRAP_CERT_VALIDITY_DAYS: i64 = 3650;

/// Build a fresh Ed25519 keypair. Single chokepoint so the algorithm choice
/// is visible in one place. Used for everything except the browser-facing REST
/// server cert (which needs an algorithm browsers will accept — see
/// `gen_keypair_browser_tls`).
fn gen_keypair() -> Result<KeyPair> {
    KeyPair::generate_ed25519()
}

fn gen_keypair_browser_tls() -> Result<KeyPair> {
    KeyPair::generate_p256()
}

const PEM_KEY_BEGIN: &str = "-----BEGIN PRIVATE KEY-----\r\n";
const PEM_KEY_END: &str = "-----END PRIVATE KEY-----\r\n";
const PEM_EOL: &str = "\r\n";
const PEM_LINE_BYTES: usize = 48;
const PEM_LINE_CHARS: usize = 64;

pub struct KeyPair {
    signer: KeyMaterial,
    pkcs8: Zeroizing<Vec<u8>>,
}

enum KeyMaterial {
    Ed25519(Ed25519KeyPair),
    Ecdsa(EcdsaKeyPair, &'static SignatureAlgorithm),
}

impl KeyPair {
    pub fn generate_ed25519() -> Result<Self> {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("generate Ed25519 keypair"))?;
        Self::from_pkcs8(pkcs8.as_ref())
    }

    pub fn generate_p256() -> Result<Self> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
                .map_err(|_| anyhow::anyhow!("generate ECDSA P-256 keypair"))?;
        Self::from_pkcs8(pkcs8.as_ref())
    }

    pub fn from_pem(pem: &str) -> Result<Self> {
        let key = parse_private_key(pem)?;
        let rustls::pki_types::PrivateKeyDer::Pkcs8(der) = &*key else {
            anyhow::bail!("private key is not PKCS#8");
        };
        Self::from_pkcs8(der.secret_pkcs8_der())
    }

    fn from_pkcs8(der: &[u8]) -> Result<Self> {
        let signer = if let Ok(key) = Ed25519KeyPair::from_pkcs8_maybe_unchecked(der) {
            KeyMaterial::Ed25519(key)
        } else if let Ok(key) = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, der) {
            KeyMaterial::Ecdsa(key, &PKCS_ECDSA_P256_SHA256)
        } else if let Ok(key) = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, der) {
            KeyMaterial::Ecdsa(key, &PKCS_ECDSA_P384_SHA384)
        } else {
            anyhow::bail!("unsupported private key type");
        };
        Ok(Self {
            signer,
            pkcs8: Zeroizing::new(der.to_vec()),
        })
    }

    #[must_use]
    pub fn serialize_der(&self) -> Zeroizing<Vec<u8>> {
        self.pkcs8.clone()
    }

    #[must_use]
    pub fn serialize_pem(&self) -> Zeroizing<String> {
        use base64::Engine as _;

        let lines = self.pkcs8.len().div_ceil(PEM_LINE_BYTES);
        let encoded = self.pkcs8.len().div_ceil(3) * 4;
        let mut out = Zeroizing::new(String::with_capacity(
            PEM_KEY_BEGIN.len() + encoded + lines * PEM_EOL.len() + PEM_KEY_END.len(),
        ));
        out.push_str(PEM_KEY_BEGIN);
        let mut line = Zeroizing::new([0_u8; PEM_LINE_CHARS]);
        for chunk in self.pkcs8.chunks(PEM_LINE_BYTES) {
            let written = base64::engine::general_purpose::STANDARD
                .encode_slice(chunk, line.as_mut_slice())
                .unwrap_or_default();
            out.push_str(
                line.get(..written)
                    .and_then(|encoded| std::str::from_utf8(encoded).ok())
                    .unwrap_or_default(),
            );
            out.push_str(PEM_EOL);
        }
        out.push_str(PEM_KEY_END);
        out
    }

    #[must_use]
    pub fn public_key_raw(&self) -> &[u8] {
        self.der_bytes()
    }
}

impl std::fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPair")
            .field("algorithm", self.algorithm())
            .finish_non_exhaustive()
    }
}

impl PublicKeyData for KeyPair {
    fn der_bytes(&self) -> &[u8] {
        match &self.signer {
            KeyMaterial::Ed25519(key) => key.public_key().as_ref(),
            KeyMaterial::Ecdsa(key, _) => key.public_key().as_ref(),
        }
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        match &self.signer {
            KeyMaterial::Ed25519(_) => &PKCS_ED25519,
            KeyMaterial::Ecdsa(_, alg) => alg,
        }
    }
}

impl SigningKey for KeyPair {
    fn sign(&self, msg: &[u8]) -> std::result::Result<Vec<u8>, rcgen::Error> {
        match &self.signer {
            KeyMaterial::Ed25519(key) => Ok(key.sign(msg).as_ref().to_vec()),
            KeyMaterial::Ecdsa(key, _) => key
                .sign(&SystemRandom::new(), msg)
                .map(|sig| sig.as_ref().to_vec())
                .map_err(|_| rcgen::Error::RingUnspecified),
        }
    }
}

fn key_identifier(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).iter().take(20).copied().collect()
}

fn random_serial() -> Result<SerialNumber> {
    let mut serial = [0_u8; 20];
    SystemRandom::new()
        .fill(&mut serial)
        .map_err(|_| anyhow::anyhow!("generate certificate serial"))?;
    if let Some(first) = serial.first_mut() {
        *first &= 0x7f;
    }
    Ok(SerialNumber::from_slice(&serial))
}

fn stamp_key_identity(params: &mut CertificateParams, key: &impl PublicKeyData) -> Result<()> {
    params.serial_number = Some(random_serial()?);
    params.key_identifier_method =
        KeyIdMethod::PreSpecified(key_identifier(&key.subject_public_key_info()));
    Ok(())
}

fn self_signed(params: &mut CertificateParams, key: &KeyPair) -> Result<rcgen::Certificate> {
    stamp_key_identity(params, key)?;
    params.self_signed(key).context("self-sign certificate")
}

fn signed_by(
    params: &mut CertificateParams,
    key: &impl PublicKeyData,
    issuer: &Issuer<'_, KeyPair>,
) -> Result<rcgen::Certificate> {
    stamp_key_identity(params, key)?;
    params.signed_by(key, issuer).context("sign certificate")
}

pub fn self_signed_cert(
    sans: Vec<String>,
) -> Result<(rustls::pki_types::CertificateDer<'static>, KeyPair)> {
    let key = KeyPair::generate_p256()?;
    let mut params = CertificateParams::new(sans)?;
    let cert = self_signed(&mut params, &key)?;
    Ok((cert.der().clone(), key))
}

/// Apply `(now-5min, now + days)` to a `CertificateParams`. The 5-minute
/// backdate absorbs reasonable clock skew across the mesh so a freshly-
/// rotated cert isn't rejected by a peer whose clock is slightly ahead.
fn set_validity_days(params: &mut CertificateParams, days: i64) {
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + time::Duration::days(days);
}

/// Capability class encoded in the plugin cert's Subject OU field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    General,
    Sensitive,
}

impl Capability {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Sensitive => "sensitive",
        }
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Capability {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "general" => Ok(Self::General),
            "sensitive" => Ok(Self::Sensitive),
            other => anyhow::bail!("unknown capability: {other}"),
        }
    }
}

/// PEM-encoded cert + key bundle for a node (server or plugin).
#[derive(Clone)]
pub struct NodeBundle {
    pub cert_pem: String,
    pub key_pem: Zeroizing<String>,
    /// CA cert so the recipient can verify the server cert.
    pub ca_cert_pem: String,
}

impl std::fmt::Debug for NodeBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeBundle")
            .field("cert_pem", &self.cert_pem)
            .field("key_pem", &"<redacted>")
            .field("ca_cert_pem", &self.ca_cert_pem)
            .finish()
    }
}

// ── Mesh-CA file paths ─────────────────────────────────────────────────
//
// Mesh material lives in a separate subtree from plugin material so the two
// trust contexts can never accidentally cross-contaminate, even when both
// listen on the same port via SNI:
//
//   <pki_dir>/mesh/ca.cert.pem         — mesh CA cert (replicated to every peer)
//   <pki_dir>/mesh/ca.key.pem          — mesh CA private key (ONLY on secure hosts)
//   <pki_dir>/mesh/server/node.{cert,key}.pem — this host's mesh-server cert (SAN=mesh.orca.local)
//   <pki_dir>/mesh/client/node.{cert,key}.pem — this host's mesh-client cert (used outbound to peers)
//
// Server cert SAN: `mesh.orca.local` (the SNI the client sends to reach this surface).
// Client cert CN:  `<hostname>` so server-side handlers can identify the caller.

#[must_use]
pub fn mesh_dir(pki_dir: &Path) -> PathBuf {
    pki_dir.join("mesh")
}
#[must_use]
pub fn mesh_ca_cert_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("ca.cert.pem")
}
#[must_use]
pub fn mesh_ca_key_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("ca.key.pem")
}
#[must_use]
pub fn mesh_server_cert_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("server/node.cert.pem")
}
#[must_use]
pub fn mesh_server_key_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("server/node.key.pem")
}
#[must_use]
pub fn mesh_client_cert_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("client/node.cert.pem")
}
#[must_use]
pub fn mesh_client_key_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("client/node.key.pem")
}

// Two-slot CA rotation. During an overlap window after a CA rotation, both
// the current CA (`ca.cert.pem`) and the previous CA (`ca.previous.cert.pem`)
// are in the trust store, so certs signed by EITHER are accepted. New certs
// (auto-rotation refreshes, new joiners) are issued under the current CA.
// `mesh_self.ca_previous_expires_at` is the deadline at which the previous
// slot is dropped from disk + trust.
#[must_use]
pub fn mesh_ca_previous_cert_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("ca.previous.cert.pem")
}
#[must_use]
pub fn mesh_ca_previous_key_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("ca.previous.key.pem")
}
#[must_use]
pub fn has_mesh_ca_previous(pki_dir: &Path) -> bool {
    mesh_ca_previous_cert_path(pki_dir).exists()
}

/// Fingerprints of CAs that have left this host's current slot, newest last.
#[must_use]
pub fn mesh_ca_retired_path(pki_dir: &Path) -> PathBuf {
    mesh_dir(pki_dir).join("ca.retired")
}

const MAX_RETIRED_MESH_CAS: usize = 64;

pub fn retired_mesh_ca_fingerprints(pki_dir: &Path) -> Result<Vec<String>> {
    match read_pki_file(mesh_ca_retired_path(pki_dir)) {
        Ok(s) => Ok(s
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).context("read retired mesh CA history"),
    }
}

pub fn ensure_mesh_ca_not_retired(pki_dir: &Path, cert_pem: &str) -> Result<()> {
    let fp = cert_fingerprint(cert_pem).context("mesh CA cert is unreadable")?;
    anyhow::ensure!(
        !retired_mesh_ca_fingerprints(pki_dir)?.contains(&fp),
        "mesh CA was previously retired by this host (downgrade)"
    );
    Ok(())
}

pub fn install_joined_mesh_ca(pki_dir: &Path, cert_pem: &str) -> Result<()> {
    ensure_mesh_ca_not_retired(pki_dir, cert_pem)?;
    atomic_write_pem(&mesh_ca_cert_path(pki_dir), cert_pem)
}

fn record_retired_mesh_ca(pki_dir: &Path, cert_pem: &str) -> Result<()> {
    let fp = cert_fingerprint(cert_pem)?;
    let mut fps = retired_mesh_ca_fingerprints(pki_dir)?;
    fps.retain(|f| f != &fp);
    fps.push(fp);
    let skip = fps.len().saturating_sub(MAX_RETIRED_MESH_CAS);
    let mut body = fps.get(skip..).unwrap_or_default().join("\n");
    body.push('\n');
    atomic_write(
        &mesh_ca_retired_path(pki_dir),
        &mesh_dir(pki_dir).join("ca.retired.tmp"),
        body.as_bytes(),
    )
}

/// SNI the paired-peer mTLS surface answers on, and the DNS name a mesh
/// server cert is issued for.
pub const MESH_SERVER_SAN: &str = "mesh.orca.local";

#[must_use]
pub fn mesh_server_sans(host_cn: &str) -> Vec<String> {
    let mut sans = mesh_shared_server_sans();
    sans.push(mesh_identity_san(host_cn));
    sans
}

/// Server SANs without the identity name: what a joiner whose CSR does not
/// ask for one gets, since its build rejects a refreshed cert with extra SANs.
fn mesh_shared_server_sans() -> Vec<String> {
    let mut sans = vec![MESH_SERVER_SAN.to_owned()];
    sans.extend(crate::mesh_compat::legacy_server_sans());
    sans
}

/// `<system id>.mesh.orca.local`: the DNS name binding a mesh leaf to a system.
#[must_use]
pub fn mesh_identity_san(host_cn: &str) -> String {
    format!("{host_cn}.{MESH_SERVER_SAN}")
}

/// The system id a mesh server cert is bound to, or `None` for a cert issued
/// without an identity name. More than one identity name is an error: the
/// cert would vouch for several systems at once.
pub fn mesh_server_identity(cert_der: &[u8]) -> Result<Option<String>> {
    let suffix = format!(".{MESH_SERVER_SAN}");
    let mut ids = cert_dns_names_der(cert_der)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|d| d.strip_suffix(&suffix).map(str::to_owned));
    let id = ids.next();
    anyhow::ensure!(
        ids.next().is_none(),
        "mesh server cert names more than one system"
    );
    Ok(id)
}

/// Per-host DNS names a mesh CLIENT cert is issued for.
#[must_use]
pub fn mesh_client_sans(host_cn: &str) -> Vec<String> {
    let mut sans = vec![mesh_identity_san(host_cn)];
    sans.extend(crate::mesh_compat::legacy_client_sans(host_cn));
    sans
}

/// DNS names a BOOTSTRAP cert is issued for.
#[must_use]
pub fn mesh_bootstrap_sans() -> Vec<String> {
    let mut sans = vec![MESH_BOOTSTRAP_SAN.to_owned()];
    sans.extend(crate::mesh_compat::legacy_bootstrap_sans());
    sans
}

/// Does this cert lack the current mesh SAN — i.e. was it issued before the
/// rename, and must be reissued before an upgraded peer can reach this host?
///
/// A cert that cannot be parsed counts as lacking it: an unreadable cert is
/// not evidence of a good one, and the cost of being wrong here is one
/// needless reissue versus an unreachable host.
#[must_use]
pub fn cert_lacks_mesh_san(cert_pem: &str) -> bool {
    !cert_dns_names(cert_pem).is_some_and(|n| n.iter().any(|d| d == MESH_SERVER_SAN))
}

/// DNS names in a cert's subjectAltName, or `None` if it cannot be parsed.
fn cert_dns_names(cert_pem: &str) -> Option<Vec<String>> {
    use rustls_pemfile::certs;
    let mut reader = cert_pem.as_bytes();
    let der = certs(&mut reader).next()?.ok()?;
    cert_dns_names_der(der.as_ref())
}

fn cert_dns_names_der(der: &[u8]) -> Option<Vec<String>> {
    let cert = Certificate::from_der(der).ok()?;
    let (_, san) = cert
        .tbs_certificate()
        .get_extension::<SubjectAltName>()
        .ok()??;
    Some(dns_names(&san.0))
}

fn dns_names(names: &[GeneralName]) -> Vec<String> {
    names
        .iter()
        .filter_map(|name| {
            if let GeneralName::DnsName(dns) = name {
                Some(dns.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn parse_cert(der: &[u8]) -> Result<Certificate> {
    Certificate::from_der(der).context("parse cert")
}

fn public_key_bytes(cert: &Certificate) -> &[u8] {
    cert.tbs_certificate()
        .subject_public_key_info()
        .subject_public_key
        .raw_bytes()
}

fn unix_secs(time: Time) -> Result<i64> {
    i64::try_from(time.to_unix_duration().as_secs()).context("certificate time out of range")
}

fn ca_issuer(ca_cert_pem: &str, ca_key: KeyPair) -> Result<Issuer<'static, KeyPair>> {
    let der = first_cert_der(ca_cert_pem).context("CA cert PEM")?;
    let ca = parse_cert(der.as_ref())?;
    anyhow::ensure!(
        public_key_bytes(&ca) == ca_key.public_key_raw(),
        "CA key does not match the CA certificate's public key"
    );
    let tbs = ca.tbs_certificate();
    let mut params = CertificateParams::default();
    params.distinguished_name = distinguished_name(tbs.subject())?;
    params.key_identifier_method = tbs
        .get_extension::<SubjectKeyIdentifier>()
        .context("parse CA subject key identifier")?
        .map_or_else(
            || KeyIdMethod::PreSpecified(key_identifier(&ca_key.subject_public_key_info())),
            |(_, id)| KeyIdMethod::PreSpecified(id.0.as_bytes().to_vec()),
        );
    params.key_usages = tbs
        .get_extension::<KeyUsage>()
        .context("parse CA key usage")?
        .map_or_else(Vec::new, |(_, ku)| key_usages(ku));
    Ok(Issuer::new(params, ca_key))
}

fn distinguished_name(name: &Name) -> Result<DistinguishedName> {
    let mut dn = DistinguishedName::new();
    for rdn in name.iter_rdn() {
        let [attr] = rdn.iter().collect::<Vec<_>>()[..] else {
            anyhow::bail!("CA subject has an RDN that is not single-valued");
        };
        let oid = attr.oid.arcs().map(u64::from).collect();
        dn.push(DnType::CustomDnType(oid), dn_value(&attr.value)?);
    }
    Ok(dn)
}

fn dn_value(value: &x509_cert::der::Any) -> Result<DnValue> {
    use rcgen::string::BmpString;
    use x509_cert::der::{Tag, Tagged};

    let text = || std::str::from_utf8(value.value()).context("CA subject attribute is not UTF-8");
    let tag = value.tag();
    if tag == Tag::BmpString {
        Ok(DnValue::BmpString(BmpString::from_utf16be(
            value.value().to_vec(),
        )?))
    } else if tag == Tag::Ia5String {
        Ok(DnValue::Ia5String(text()?.try_into()?))
    } else if tag == Tag::PrintableString {
        Ok(DnValue::PrintableString(text()?.try_into()?))
    } else if tag == Tag::TeletexString {
        Ok(DnValue::TeletexString(text()?.try_into()?))
    } else if tag == Tag::Utf8String {
        Ok(DnValue::Utf8String(text()?.to_owned()))
    } else {
        anyhow::bail!("CA subject attribute has unsupported string type {tag}")
    }
}

fn key_usages(ku: KeyUsage) -> Vec<KeyUsagePurpose> {
    [
        (ku.digital_signature(), KeyUsagePurpose::DigitalSignature),
        (ku.non_repudiation(), KeyUsagePurpose::ContentCommitment),
        (ku.key_encipherment(), KeyUsagePurpose::KeyEncipherment),
        (ku.data_encipherment(), KeyUsagePurpose::DataEncipherment),
        (ku.key_agreement(), KeyUsagePurpose::KeyAgreement),
        (ku.key_cert_sign(), KeyUsagePurpose::KeyCertSign),
        (ku.crl_sign(), KeyUsagePurpose::CrlSign),
        (ku.encipher_only(), KeyUsagePurpose::EncipherOnly),
        (ku.decipher_only(), KeyUsagePurpose::DecipherOnly),
    ]
    .into_iter()
    .filter_map(|(set, purpose)| set.then_some(purpose))
    .collect()
}

struct PeerCsr {
    public_key: CsrPublicKey,
    dns_names: Vec<String>,
}

struct CsrPublicKey {
    raw: Vec<u8>,
    alg: &'static SignatureAlgorithm,
}

impl PublicKeyData for CsrPublicKey {
    fn der_bytes(&self) -> &[u8] {
        &self.raw
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        self.alg
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CsrAlgorithm {
    Ed25519,
    EcdsaP256Sha256,
    EcdsaP384Sha384,
}

impl CsrAlgorithm {
    fn from_signature(alg: &x509_cert::spki::AlgorithmIdentifierOwned) -> Result<Self> {
        use x509_cert::der::oid::db::{rfc5912, rfc8410};

        anyhow::ensure!(
            alg.parameters.is_none(),
            "CSR signature algorithm carries parameters"
        );
        match alg.oid {
            rfc8410::ID_ED_25519 => Ok(Self::Ed25519),
            rfc5912::ECDSA_WITH_SHA_256 => Ok(Self::EcdsaP256Sha256),
            rfc5912::ECDSA_WITH_SHA_384 => Ok(Self::EcdsaP384Sha384),
            other => anyhow::bail!("unsupported CSR signature algorithm {other}"),
        }
    }

    fn ensure_key_matches(self, spki: &x509_cert::spki::AlgorithmIdentifierOwned) -> Result<()> {
        use x509_cert::der::oid::ObjectIdentifier;
        use x509_cert::der::oid::db::{rfc5912, rfc8410};

        let curve = |spki: &x509_cert::spki::AlgorithmIdentifierOwned| -> Option<ObjectIdentifier> {
            spki.parameters.as_ref()?.decode_as().ok()
        };
        let matches = match self {
            Self::Ed25519 => spki.oid == rfc8410::ID_ED_25519 && spki.parameters.is_none(),
            Self::EcdsaP256Sha256 => {
                spki.oid == rfc5912::ID_EC_PUBLIC_KEY && curve(spki) == Some(rfc5912::SECP_256_R_1)
            }
            Self::EcdsaP384Sha384 => {
                spki.oid == rfc5912::ID_EC_PUBLIC_KEY && curve(spki) == Some(rfc5912::SECP_384_R_1)
            }
        };
        anyhow::ensure!(
            matches,
            "CSR public key type does not match its signature algorithm"
        );
        Ok(())
    }

    fn rcgen(self) -> &'static SignatureAlgorithm {
        match self {
            Self::Ed25519 => &PKCS_ED25519,
            Self::EcdsaP256Sha256 => &PKCS_ECDSA_P256_SHA256,
            Self::EcdsaP384Sha384 => &PKCS_ECDSA_P384_SHA384,
        }
    }

    fn verify(self, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
        use rustls::pki_types::alg_id;

        let (key_alg, sig_alg) = match self {
            Self::Ed25519 => (alg_id::ED25519, alg_id::ED25519),
            Self::EcdsaP256Sha256 => (alg_id::ECDSA_P256, alg_id::ECDSA_SHA256),
            Self::EcdsaP384Sha384 => (alg_id::ECDSA_P384, alg_id::ECDSA_SHA384),
        };
        let provider = crate::tls::crypto_provider();
        let verifier = provider
            .signature_verification_algorithms
            .all
            .iter()
            .find(|v| v.public_key_alg_id() == key_alg && v.signature_alg_id() == sig_alg)
            .context("no verifier for the CSR signature algorithm")?;
        verifier
            .verify_signature(public_key, message, signature)
            .map_err(|_| anyhow::anyhow!("CSR signature does not verify"))
    }
}

fn csr_info_bytes(csr_der: &[u8]) -> Result<&[u8]> {
    use x509_cert::der::{Header, Reader as _, SliceReader};

    let mut reader = SliceReader::new(csr_der).context("read CSR")?;
    Header::decode(&mut reader).context("read CSR header")?;
    reader
        .tlv_bytes()
        .context("read CSR certificationRequestInfo")
}

fn verified_csr(csr_pem: &str) -> Result<PeerCsr> {
    use x509_cert::request::CertReq;

    let der = rustls_pemfile::csr(&mut csr_pem.as_bytes())
        .context("read CSR PEM")?
        .context("no CSR in PEM")?;
    let csr = CertReq::from_der(der.as_ref()).context("parse CSR")?;
    let alg = CsrAlgorithm::from_signature(&csr.algorithm)?;
    alg.ensure_key_matches(&csr.info.public_key.algorithm)?;
    let raw = csr.info.public_key.subject_public_key.raw_bytes().to_vec();
    alg.verify(
        &raw,
        csr_info_bytes(der.as_ref())?,
        csr.signature.raw_bytes(),
    )?;
    Ok(PeerCsr {
        dns_names: csr_dns_names(&csr.info)?,
        public_key: CsrPublicKey {
            raw,
            alg: alg.rcgen(),
        },
    })
}

fn csr_dns_names(info: &x509_cert::request::CertReqInfo) -> Result<Vec<String>> {
    use x509_cert::der::oid::AssociatedOid;
    use x509_cert::request::ExtensionReq;

    let mut names = Vec::new();
    for attr in info.attributes.iter() {
        anyhow::ensure!(
            attr.oid == ExtensionReq::OID,
            "CSR carries an unsupported attribute {}",
            attr.oid
        );
        for value in attr.values.iter() {
            let request =
                ExtensionReq::from_der(&value.to_der()?).context("parse CSR extension request")?;
            for ext in request
                .0
                .iter()
                .filter(|ext| ext.extn_id == SubjectAltName::OID)
            {
                let san = SubjectAltName::from_der(ext.extn_value.as_bytes())
                    .context("parse CSR subjectAltName")?;
                names.extend(dns_names(&san.0));
            }
        }
    }
    Ok(names)
}

// ── Mesh-CA init + issuance ────────────────────────────────────────────

/// Founder bootstrap. Creates a fresh mesh CA + this host's mesh server cert +
/// this host's mesh client cert. Idempotent: re-running with an existing CA is
/// a no-op (returns Ok without regenerating).
///
/// `host_cn` is the CN baked into both the server and client certs — typically
/// the host's `gethostname()`. Used by peers to identify the caller.
pub fn init_mesh_ca(pki_dir: &Path, host_cn: &str) -> Result<()> {
    if mesh_ca_cert_path(pki_dir).exists() {
        return Ok(());
    }
    std::fs::create_dir_all(mesh_dir(pki_dir))
        .with_context(|| format!("create mesh dir {}", mesh_dir(pki_dir).display()))?;

    let ca_key = gen_keypair()?;
    let mut ca_params = CertificateParams::new(Vec::<String>::new())?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    set_validity_days(&mut ca_params, CA_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-mesh-ca");
        dn.push(DnType::OrganizationName, "orca");
        ca_params.distinguished_name = dn;
    }
    let ca_cert = self_signed(&mut ca_params, &ca_key)?;
    write_pem(&mesh_ca_cert_path(pki_dir), &ca_cert.pem())?;
    write_pem(&mesh_ca_key_path(pki_dir), &ca_key.serialize_pem())?;

    let issuer = Issuer::new(ca_params, ca_key);
    issue_mesh_server_cert(pki_dir, &issuer, host_cn)?;
    issue_mesh_client_cert(pki_dir, &issuer, host_cn)?;
    Ok(())
}

fn mesh_server_cert(
    issuer: &Issuer<'_, KeyPair>,
    host_cn: &str,
) -> Result<(rcgen::Certificate, KeyPair)> {
    let key = gen_keypair()?;
    let mut params = CertificateParams::new(mesh_server_sans(host_cn))?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    set_validity_days(&mut params, PEER_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-mesh-server");
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, "mesh-server");
        params.distinguished_name = dn;
    }
    let cert = signed_by(&mut params, &key, issuer)?;
    Ok((cert, key))
}

fn mesh_client_cert(
    issuer: &Issuer<'_, KeyPair>,
    host_cn: &str,
) -> Result<(rcgen::Certificate, KeyPair)> {
    let key = gen_keypair()?;
    let mut params = CertificateParams::new(mesh_client_sans(host_cn))?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    set_validity_days(&mut params, PEER_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host_cn.to_owned());
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, "mesh-client");
        params.distinguished_name = dn;
    }
    let cert = signed_by(&mut params, &key, issuer)?;
    Ok((cert, key))
}

fn issue_mesh_server_cert(
    pki_dir: &Path,
    issuer: &Issuer<'_, KeyPair>,
    host_cn: &str,
) -> Result<()> {
    let (cert, key) = mesh_server_cert(issuer, host_cn)?;
    let server_dir = mesh_dir(pki_dir).join("server");
    std::fs::create_dir_all(&server_dir)?;
    write_pem(&mesh_server_cert_path(pki_dir), &cert.pem())?;
    write_pem(&mesh_server_key_path(pki_dir), &key.serialize_pem())?;
    Ok(())
}

fn issue_mesh_client_cert(
    pki_dir: &Path,
    issuer: &Issuer<'_, KeyPair>,
    host_cn: &str,
) -> Result<()> {
    let (cert, key) = mesh_client_cert(issuer, host_cn)?;
    let client_dir = mesh_dir(pki_dir).join("client");
    std::fs::create_dir_all(&client_dir)?;
    write_pem(&mesh_client_cert_path(pki_dir), &cert.pem())?;
    write_pem(&mesh_client_key_path(pki_dir), &key.serialize_pem())?;
    Ok(())
}

/// Load this host's mesh server bundle (cert + key + mesh CA cert).
pub fn load_mesh_server(pki_dir: &Path) -> Result<NodeBundle> {
    Ok(NodeBundle {
        cert_pem: read_pki_file(mesh_server_cert_path(pki_dir))
            .context("mesh server cert not found — run `orca mesh init`")?,
        key_pem: read_key_file(mesh_server_key_path(pki_dir))
            .context("mesh server key not found — run `orca mesh init`")?,
        ca_cert_pem: read_pki_file(mesh_ca_cert_path(pki_dir))
            .context("mesh CA cert not found — run `orca mesh init`")?,
    })
}

/// Load this host's mesh client bundle (used to dial peers).
pub fn load_mesh_client(pki_dir: &Path) -> Result<NodeBundle> {
    Ok(NodeBundle {
        cert_pem: read_pki_file(mesh_client_cert_path(pki_dir))
            .context("mesh client cert not found — run `orca mesh init`")?,
        key_pem: read_key_file(mesh_client_key_path(pki_dir))
            .context("mesh client key not found — run `orca mesh init`")?,
        ca_cert_pem: read_pki_file(mesh_ca_cert_path(pki_dir))
            .context("mesh CA cert not found — run `orca mesh init`")?,
    })
}

/// True if this host has the mesh CA private key — i.e. can sign new peer
/// certs. v1: only the founder. v2: every secure host after CA replication.
#[must_use]
pub fn has_mesh_ca_key(pki_dir: &Path) -> bool {
    mesh_ca_key_path(pki_dir).exists()
}

// ── CSR-based peer enrollment ────────────────────────────────────────────────

/// Role of the cert being requested by a joining peer. Determines SAN / OU /
/// EKU after the founder enforces naming policy.
#[derive(Debug, Clone, Copy)]
pub enum PeerRole {
    /// Outbound client cert — used by the peer to dial other hosts.
    Client,
    /// Inbound server cert — bound to SNI `mesh.orca.local`.
    Server,
}

/// Joiner side. Generate a fresh keypair locally, build a CSR for the given
/// role, and return `(csr_pem, key_pem)`. The private key never leaves this
/// host; only `csr_pem` is sent to the inviting peer.
pub fn build_peer_csr(peer_cn: &str, role: PeerRole) -> Result<(String, Zeroizing<String>)> {
    let key = gen_keypair()?;
    let sans = match role {
        PeerRole::Client => mesh_client_sans(peer_cn),
        PeerRole::Server => mesh_server_sans(peer_cn),
    };
    let mut params = CertificateParams::new(sans)?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![match role {
        PeerRole::Client => ExtendedKeyUsagePurpose::ClientAuth,
        PeerRole::Server => ExtendedKeyUsagePurpose::ServerAuth,
    }];
    let mut dn = DistinguishedName::new();
    dn.push(
        DnType::CommonName,
        match role {
            PeerRole::Client => peer_cn.to_owned(),
            PeerRole::Server => "orca-mesh-server".to_owned(),
        },
    );
    dn.push(DnType::OrganizationName, "orca");
    dn.push(
        DnType::OrganizationalUnitName,
        match role {
            PeerRole::Client => "mesh-client",
            PeerRole::Server => "mesh-server",
        },
    );
    params.distinguished_name = dn;

    let csr = params.serialize_request(&key)?;
    Ok((csr.pem()?, key.serialize_pem()))
}

pub fn sign_peer_csr(
    pki_dir: &Path,
    csr_pem: &str,
    peer_cn: &str,
    role: PeerRole,
) -> Result<(String, String)> {
    anyhow::ensure!(
        has_mesh_ca_key(pki_dir),
        "this host does not have the mesh CA private key — cannot sign peer CSRs"
    );

    let ca_cert_pem = read_pki_file(mesh_ca_cert_path(pki_dir)).context("read mesh CA cert")?;
    let ca_key_pem = read_key_file(mesh_ca_key_path(pki_dir)).context("read mesh CA key")?;
    let ca_key = KeyPair::from_pem(&ca_key_pem)?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key)?;

    let csr = verified_csr(csr_pem).context("parse / verify peer CSR")?;

    // Enforce naming policy: rewrite SAN, DN, EKU regardless of what the
    // joiner asked for. Joiner-controlled fields are not trusted; the only
    // request honoured is whether a server cert carries the identity name,
    // and that name is always `peer_cn`'s.
    let wants_identity = csr
        .dns_names
        .iter()
        .any(|d| *d == mesh_identity_san(peer_cn));
    let sans = match role {
        PeerRole::Client => mesh_client_sans(peer_cn),
        PeerRole::Server if wants_identity => mesh_server_sans(peer_cn),
        PeerRole::Server => mesh_shared_server_sans(),
    };
    let mut params = {
        let mut p = CertificateParams::new(sans)?;
        p.is_ca = IsCa::NoCa;
        p.extended_key_usages = vec![match role {
            PeerRole::Client => ExtendedKeyUsagePurpose::ClientAuth,
            PeerRole::Server => ExtendedKeyUsagePurpose::ServerAuth,
        }];
        set_validity_days(&mut p, PEER_VALIDITY_DAYS);
        let mut dn = DistinguishedName::new();
        dn.push(
            DnType::CommonName,
            match role {
                PeerRole::Client => peer_cn.to_owned(),
                PeerRole::Server => "orca-mesh-server".to_owned(),
            },
        );
        dn.push(DnType::OrganizationName, "orca");
        dn.push(
            DnType::OrganizationalUnitName,
            match role {
                PeerRole::Client => "mesh-client",
                PeerRole::Server => "mesh-server",
            },
        );
        p.distinguished_name = dn;
        p
    };

    let cert = signed_by(&mut params, &csr.public_key, &issuer)?;
    Ok((cert.pem(), ca_cert_pem))
}

// ── CA-key replication ───────────────────────────────────────────────────────

pub fn export_mesh_ca_keypair(pki_dir: &Path) -> Result<(String, Zeroizing<String>)> {
    let cert = read_pki_file(mesh_ca_cert_path(pki_dir)).context("export: read mesh CA cert")?;
    let key = read_key_file(mesh_ca_key_path(pki_dir))
        .context("export: read mesh CA key — this host is not founder-equivalent")?;
    Ok((cert, key))
}

pub fn import_mesh_ca_keypair(pki_dir: &Path, cert_pem: &str, key_pem: &str) -> Result<()> {
    let existing_cert = read_pki_file(mesh_ca_cert_path(pki_dir))
        .context("import: read local mesh CA cert (run `orca mesh join` first)")?;
    anyhow::ensure!(
        existing_cert.trim() == cert_pem.trim(),
        "imported CA cert does not match local mesh CA — refusing to install foreign key"
    );
    ensure_key_matches_cert(cert_pem, key_pem).context("imported key does not match CA cert")?;
    ensure_mesh_ca_not_retired(pki_dir, cert_pem)?;
    create_new_key_pem(&mesh_ca_key_path(pki_dir), key_pem)
}

fn create_new_key_pem(path: &Path, pem: &str) -> Result<()> {
    use std::io::Write;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            anyhow::bail!("the mesh CA key path is a symlink; refusing to write through it")
        }
        Ok(_) => anyhow::bail!("this host already holds a mesh CA key; a peer cannot replace it"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("stat {}", path.display())),
    }
    let mut f = match key_file_options().open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!("this host already holds a mesh CA key; a peer cannot replace it")
        }
        Err(e) => return Err(e).with_context(|| format!("create {}", path.display())),
    };
    if let Err(e) = f.write_all(pem.as_bytes()).and_then(|()| f.sync_all()) {
        drop(f);
        if let Err(rm) = std::fs::remove_file(path) {
            return Err(e).with_context(|| {
                format!(
                    "write {}; removing the partial key also failed: {rm}",
                    path.display()
                )
            });
        }
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    sync_parent_dir(path)
}

fn key_file_options() -> std::fs::OpenOptions {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts
}

fn sync_parent_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::File::open(parent)
            .and_then(|d| d.sync_all())
            .with_context(|| format!("fsync {}", parent.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Fails unless `key_pem` is the private half of the public key in `cert_pem`.
pub fn ensure_key_matches_cert(cert_pem: &str, key_pem: &str) -> Result<()> {
    use rustls_pemfile::certs;
    let key = KeyPair::from_pem(key_pem).context("key is not valid PEM")?;
    let der = certs(&mut cert_pem.as_bytes())
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")?;
    let cert = parse_cert(der.as_ref())?;
    anyhow::ensure!(
        public_key_bytes(&cert) == key.public_key_raw(),
        "key does not match the certificate's public key"
    );
    Ok(())
}

/// Fails unless `cert_pem` is a CA (`basicConstraints CA:TRUE`) valid at `now`.
pub fn ensure_valid_ca_cert(cert_pem: &str, now: i64) -> Result<()> {
    use rustls_pemfile::certs;
    let der = certs(&mut cert_pem.as_bytes())
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")?;
    let cert = parse_cert(der.as_ref())?;
    let tbs = cert.tbs_certificate();
    let is_ca = tbs
        .get_extension::<x509_cert::ext::pkix::BasicConstraints>()
        .context("parse basic constraints")?
        .is_some_and(|(_, constraints)| constraints.ca);
    anyhow::ensure!(is_ca, "certificate is not a CA");
    let validity = tbs.validity();
    anyhow::ensure!(
        unix_secs(validity.not_before)? <= now && now <= unix_secs(validity.not_after)?,
        "certificate is outside its validity period"
    );
    Ok(())
}

// ── Cert rotation primitives ─────────────────────────────────────────────────
//
// Short cert lifetimes (PEER_VALIDITY_DAYS = 30) require seamless rotation.
// The two pieces that make rotation safe:
//
//   * `atomic_write_pem` — write-to-tmp + rename(2). Readers (TLS resolver,
//     outbound dial path) either see the old file or the new file, never a
//     half-written one.
//   * `should_rotate(cert_pem, threshold_days)` — parses the cert, returns
//     true when `not_after - now < threshold_days`. The rotation task in
//     system::mesh::cert_rotation polls every cert and reissues when this
//     fires.
//
// The TLS resolver in plugin_host reads certs from disk on every handshake,
// so an atomic file swap is enough — no in-process cache to invalidate.

/// Days remaining until `cert_pem` expires. Negative for already-expired.
pub fn cert_days_remaining(cert_pem: &str) -> Result<i64> {
    use rustls_pemfile::certs;
    let mut reader = cert_pem.as_bytes();
    let der = certs(&mut reader)
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")?;
    let cert = parse_cert(der.as_ref()).context("parse cert for not_after")?;
    let not_after_secs = unix_secs(cert.tbs_certificate().validity().not_after)?;
    let now_secs = time::OffsetDateTime::now_utc().unix_timestamp();
    Ok((not_after_secs - now_secs) / 86_400)
}

/// True iff the cert is within `threshold_days` of expiring (or already past).
pub fn should_rotate(cert_pem: &str, threshold_days: i64) -> Result<bool> {
    Ok(cert_days_remaining(cert_pem)? <= threshold_days)
}

// ── Mesh cert status ─────────────────────────────────────────────────────────
//
// Hoisted up from the `mesh` crate (was `MeshCertStatusOutput`) so cert-status
// reads no longer require a mesh dependency — the `system` crate exposes this
// via `system.certs.list` without depending on `mesh`. Pure filesystem read; no
// DB, no network. The DB-backed `secure` policy flag is layered on by the
// caller (utils has no DB access).

#[derive::snake_aliases]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One cert's expiry summary.")]
pub struct CertInfo {
    pub cn: String,
    pub fingerprint: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub days_remaining: i64,
}

#[derive::snake_aliases]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Mesh cert + trust status for a host: founder/member flags, each mesh cert's days-remaining, and the running orca version."
)]
pub struct MeshCertStatus {
    #[serde(flatten)]
    pub membership: MeshMembership,
    #[serde(default)]
    #[schemars(
        description = "Running orca version of the host this status describes. For a peer-dispatched (`--peer`) call this is the *remote* host's version, since the handler executes on that host."
    )]
    pub version: String,
    #[serde(default)]
    #[schemars(
        description = "Tier-2 secrets-storage permission. Independent of cert trust — a fully paired host can still refuse to be a secrets sink. Left at its default by [`mesh_cert_status`]; the caller fills it from the DB policy."
    )]
    pub secure: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_ca: Option<CertInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leaf_server: Option<CertInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leaf_client: Option<CertInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_previous: Option<CertInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<CertInfo>,
}

#[derive(
    serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy, Debug, Default,
)]
pub struct MeshMembership {
    pub founder: bool,
    pub member: bool,
}

#[must_use]
pub fn mesh_cert_status(pki_dir: &Path, version: &str) -> MeshCertStatus {
    let parse = |path: PathBuf| -> Option<CertInfo> {
        let pem = read_pki_file(&path).ok()?;
        let days = cert_days_remaining(&pem).ok()?;
        Some(CertInfo {
            days_remaining: days,
            ..Default::default()
        })
    };
    MeshCertStatus {
        membership: MeshMembership {
            founder: has_mesh_ca_key(pki_dir),
            member: mesh_ca_cert_path(pki_dir).exists(),
        },
        version: version.to_owned(),
        secure: false,
        mesh_ca: parse(mesh_ca_cert_path(pki_dir)),
        leaf_server: parse(mesh_server_cert_path(pki_dir)),
        leaf_client: parse(mesh_client_cert_path(pki_dir)),
        ca_previous: parse(mesh_ca_previous_cert_path(pki_dir)),
        bootstrap: parse(bootstrap_cert_path(pki_dir)),
    }
}

/// Atomic file write via `<path>.tmp`: readers of `path` see either the old
/// or the new content, never a partial file, and the rename survives a crash.
pub fn atomic_write_pem(path: &Path, contents: &str) -> Result<()> {
    atomic_write(path, &path.with_extension("pem.tmp"), contents.as_bytes())
}

fn atomic_write(path: &Path, tmp: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create parent {}", parent.display()))?;
    }
    match std::fs::remove_file(tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove stale {}", tmp.display())),
    }
    let mut f = key_file_options()
        .open(tmp)
        .with_context(|| format!("open tmp {}", tmp.display()))?;
    f.write_all(contents)
        .and_then(|()| f.sync_all())
        .with_context(|| format!("write {}", tmp.display()))?;
    drop(f);
    std::fs::rename(tmp, path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    sync_parent_dir(path)
}

/// Re-issue this host's mesh server cert against the local mesh CA. Requires
/// `has_mesh_ca_key`. New keypair, new SAN/CN/EKU material (identical to
/// init-time issuance). Atomic on disk.
pub fn reissue_mesh_server_cert(pki_dir: &Path, host_cn: &str) -> Result<()> {
    anyhow::ensure!(
        has_mesh_ca_key(pki_dir),
        "reissue: this host does not have the mesh CA private key"
    );
    let ca_cert_pem = read_pki_file(mesh_ca_cert_path(pki_dir))?;
    let ca_key_pem = read_key_file(mesh_ca_key_path(pki_dir))?;
    let ca_key = KeyPair::from_pem(&ca_key_pem)?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key)?;

    let (cert, key) = mesh_server_cert(&issuer, host_cn)?;
    atomic_write_pem(&mesh_server_cert_path(pki_dir), &cert.pem())?;
    atomic_write_pem(&mesh_server_key_path(pki_dir), &key.serialize_pem())?;
    Ok(())
}

/// Re-issue this host's mesh client cert against the local mesh CA. Same
/// preconditions as `reissue_mesh_server_cert`.
pub fn reissue_mesh_client_cert(pki_dir: &Path, host_cn: &str) -> Result<()> {
    anyhow::ensure!(
        has_mesh_ca_key(pki_dir),
        "reissue: this host does not have the mesh CA private key"
    );
    let ca_cert_pem = read_pki_file(mesh_ca_cert_path(pki_dir))?;
    let ca_key_pem = read_key_file(mesh_ca_key_path(pki_dir))?;
    let ca_key = KeyPair::from_pem(&ca_key_pem)?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key)?;

    let (cert, key) = mesh_client_cert(&issuer, host_cn)?;
    atomic_write_pem(&mesh_client_cert_path(pki_dir), &cert.pem())?;
    atomic_write_pem(&mesh_client_key_path(pki_dir), &key.serialize_pem())?;
    Ok(())
}

// ── CA rotation (two-slot with overlap) ──────────────────────────────────────

pub fn rotate_mesh_ca(pki_dir: &Path) -> Result<()> {
    anyhow::ensure!(
        has_mesh_ca_key(pki_dir),
        "ca-rotate: this host does not have the mesh CA private key"
    );
    let cur_cert = mesh_ca_cert_path(pki_dir);
    let cur_key = mesh_ca_key_path(pki_dir);
    let prev_cert = mesh_ca_previous_cert_path(pki_dir);
    let prev_key = mesh_ca_previous_key_path(pki_dir);

    // Slide current → previous (overwrites any older previous slot).
    let cur_cert_pem = read_pki_file(&cur_cert).context("read current CA cert")?;
    let cur_key_pem = read_key_file(&cur_key).context("read current CA key")?;
    record_retired_mesh_ca(pki_dir, &cur_cert_pem)?;
    atomic_write_pem(&prev_cert, &cur_cert_pem)?;
    atomic_write_pem(&prev_key, &cur_key_pem)?;

    // Generate fresh current.
    let new_key = gen_keypair()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    set_validity_days(&mut params, CA_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-mesh-ca");
        dn.push(DnType::OrganizationName, "orca");
        params.distinguished_name = dn;
    }
    let new_cert = self_signed(&mut params, &new_key)?;
    atomic_write_pem(&cur_cert, &new_cert.pem())?;
    atomic_write_pem(&cur_key, &new_key.serialize_pem())?;
    Ok(())
}

/// Drop the previous CA slot. Called once the overlap window expires.
/// Idempotent: missing files are not an error.
pub fn drop_mesh_ca_previous(pki_dir: &Path) -> Result<()> {
    for p in [
        mesh_ca_previous_cert_path(pki_dir),
        mesh_ca_previous_key_path(pki_dir),
    ] {
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("remove {}", p.display()))?;
        }
    }
    Ok(())
}

pub fn remove_mesh_ca_keys(pki_dir: &Path) -> Result<()> {
    for p in [
        mesh_ca_key_path(pki_dir),
        mesh_ca_previous_key_path(pki_dir),
    ] {
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("remove {}", p.display()))?;
        }
    }
    Ok(())
}

/// Install both CA slots from a peer (CA replication that's two-slot-aware).
/// `previous_*` may be None when the source mesh has never rotated. Both
/// slots are verified before write (cert+key match).
pub fn import_mesh_ca_state(
    pki_dir: &Path,
    current_cert_pem: &str,
    current_key_pem: &str,
    previous_cert_pem: Option<&str>,
    previous_key_pem: Option<&str>,
) -> Result<()> {
    ensure_key_matches_cert(current_cert_pem, current_key_pem)
        .context("imported current key does not match current cert")?;
    if let (Some(c), Some(k)) = (previous_cert_pem, previous_key_pem) {
        ensure_key_matches_cert(c, k)
            .context("imported previous key does not match previous cert")?;
    }

    for old in [
        mesh_ca_previous_cert_path(pki_dir),
        mesh_ca_cert_path(pki_dir),
    ] {
        if let Ok(pem) = read_pki_file(&old)
            && pem.trim() != current_cert_pem.trim()
        {
            record_retired_mesh_ca(pki_dir, &pem)?;
        }
    }
    atomic_write_pem(&mesh_ca_cert_path(pki_dir), current_cert_pem)?;
    atomic_write_pem(&mesh_ca_key_path(pki_dir), current_key_pem)?;
    if let (Some(c), Some(k)) = (previous_cert_pem, previous_key_pem) {
        atomic_write_pem(&mesh_ca_previous_cert_path(pki_dir), c)?;
        atomic_write_pem(&mesh_ca_previous_key_path(pki_dir), k)?;
    }
    Ok(())
}

/// Build a `RootCertStore` containing every CA cert PEM in the iterator.
/// Used by the mesh trust path to span the overlap window where both
/// current and previous CAs validate inbound certs.
pub fn ca_root_store_multi<'a, I: IntoIterator<Item = &'a str>>(
    ca_pems: I,
) -> Result<rustls::RootCertStore> {
    use rustls_pemfile::certs;
    let mut store = rustls::RootCertStore::empty();
    for pem in ca_pems {
        for der in certs(&mut pem.as_bytes()) {
            store.add(der.context("parse CA cert")?)?;
        }
    }
    Ok(store)
}

pub struct RefreshCsrPems {
    pub client_csr: String,
    pub client_key: Zeroizing<String>,
    pub server_csr: String,
    pub server_key: Zeroizing<String>,
}

impl std::fmt::Debug for RefreshCsrPems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefreshCsrPems")
            .field("client_csr", &self.client_csr)
            .field("client_key", &"<redacted>")
            .field("server_csr", &self.server_csr)
            .field("server_key", &"<redacted>")
            .finish()
    }
}

pub fn build_refresh_csrs(host_cn: &str) -> Result<RefreshCsrPems> {
    let (client_csr, client_key) = build_peer_csr(host_cn, PeerRole::Client)?;
    let (server_csr, server_key) = build_peer_csr(host_cn, PeerRole::Server)?;
    Ok(RefreshCsrPems {
        client_csr,
        client_key,
        server_csr,
        server_key,
    })
}

#[derive(Clone, Copy)]
pub struct PeerPems<'a> {
    pub cert: &'a str,
    pub key: &'a str,
}

impl std::fmt::Debug for PeerPems<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerPems")
            .field("cert", &self.cert)
            .field("key", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RefreshedPeerCerts<'a> {
    pub client: PeerPems<'a>,
    pub server: PeerPems<'a>,
}

pub fn install_refreshed_peer_certs(
    pki_dir: &Path,
    host_cn: &str,
    certs: &RefreshedPeerCerts<'_>,
) -> Result<()> {
    verify_refreshed_peer_certs(pki_dir, host_cn, certs)?;
    atomic_write_pem(&mesh_client_cert_path(pki_dir), certs.client.cert)?;
    atomic_write_pem(&mesh_client_key_path(pki_dir), certs.client.key)?;
    atomic_write_pem(&mesh_server_cert_path(pki_dir), certs.server.cert)?;
    atomic_write_pem(&mesh_server_key_path(pki_dir), certs.server.key)?;
    Ok(())
}

pub fn verify_refreshed_peer_certs(
    pki_dir: &Path,
    host_cn: &str,
    certs: &RefreshedPeerCerts<'_>,
) -> Result<()> {
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{ServerName, UnixTime};

    let mut ca_pems = vec![read_pki_file(mesh_ca_cert_path(pki_dir)).context("read mesh CA cert")?];
    if let Ok(prev) = read_pki_file(mesh_ca_previous_cert_path(pki_dir)) {
        ca_pems.push(prev);
    }
    let roots = Arc::new(ca_root_store_multi(ca_pems.iter().map(String::as_str))?);
    let provider = Arc::new(crate::tls::crypto_provider());
    let now = UnixTime::now();

    let client_der = first_cert_der(certs.client.cert).context("refreshed client cert")?;
    let server_der = first_cert_der(certs.server.cert).context("refreshed server cert")?;

    rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::clone(&roots),
        Arc::clone(&provider),
    )
    .build()
    .context("build refreshed-leaf client verifier")?
    .verify_client_cert(&client_der, &[], now)
    .context("refreshed client cert does not verify against the mesh CA")?;
    rustls::client::WebPkiServerVerifier::builder_with_provider(roots, provider)
        .build()
        .context("build refreshed-leaf server verifier")?
        .verify_server_cert(
            &server_der,
            &[],
            &ServerName::try_from(MESH_SERVER_SAN)?,
            &[],
            now,
        )
        .context("refreshed server cert does not verify against the mesh CA")?;

    check_refreshed_leaf(
        "client",
        certs.client,
        &client_der,
        host_cn,
        mesh_client_sans(host_cn),
    )?;
    check_refreshed_leaf(
        "server",
        certs.server,
        &server_der,
        "orca-mesh-server",
        mesh_server_sans(host_cn),
    )
    // A signer that predates identity names issues without one. Once this
    // host holds an identity name, peers pin it and would refuse a cert
    // without one, so that downgrade is refused here instead. An unreadable
    // current cert can't rule out a pin, so it refuses too.
    .or_else(|e| {
        const REMEDY: &str = "upgrade a CA-key holder, or run \
             `orca system mesh update --action unpin --id <this host>` on each peer";
        let current = read_pki_file(mesh_server_cert_path(pki_dir))
            .context("read current server cert")
            .and_then(|p| first_cert_der(&p))
            .and_then(|d| mesh_server_identity(&d));
        match current {
            Ok(Some(_)) => {
                return Err(e.context(format!(
                    "refreshed server cert has no identity name but the current one has; \
                     the signer predates identity names; keeping the current cert; {REMEDY}"
                )));
            }
            Err(read_err) => {
                return Err(e.context(format!(
                    "refreshed server cert has no identity name and the current one is \
                     unreadable ({read_err:#}); keeping the current cert; {REMEDY}"
                )));
            }
            Ok(None) => {}
        }
        check_refreshed_leaf(
            "server",
            certs.server,
            &server_der,
            "orca-mesh-server",
            mesh_shared_server_sans(),
        )
        .map_err(|_| e)
    })
}

fn first_cert_der(cert_pem: &str) -> Result<rustls::pki_types::CertificateDer<'static>> {
    rustls_pemfile::certs(&mut cert_pem.as_bytes())
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")
}

fn check_refreshed_leaf(
    role: &str,
    pems: PeerPems<'_>,
    cert_der: &[u8],
    expected_cn: &str,
    mut expected_sans: Vec<String>,
) -> Result<()> {
    let cert = parse_cert(cert_der).context("parse refreshed cert")?;
    let key = KeyPair::from_pem(pems.key).context("parse refresh CSR key")?;
    anyhow::ensure!(
        public_key_bytes(&cert) == key.public_key_raw(),
        "refreshed {role} cert does not carry the key from our CSR"
    );
    let cn = peer_common_name(cert_der)?;
    anyhow::ensure!(
        cn == expected_cn,
        "refreshed {role} cert CN is {cn:?}, expected {expected_cn:?}"
    );
    let mut sans = cert_dns_names(pems.cert).context("refreshed cert has no readable SANs")?;
    sans.sort();
    expected_sans.sort();
    anyhow::ensure!(
        sans == expected_sans,
        "refreshed {role} cert SANs {sans:?} differ from expected {expected_sans:?}"
    );
    Ok(())
}

// ── File paths (plugin / legacy)─────────────────────────────────────────────

#[must_use]
pub fn ca_cert_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("ca.cert.pem")
}
#[must_use]
pub fn ca_key_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("ca.key.pem")
}
#[must_use]
pub fn server_cert_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("server/node.cert.pem")
}
#[must_use]
pub fn server_key_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("server/node.key.pem")
}
#[must_use]
pub fn plugin_cert_path(pki_dir: &Path, plugin_id: &str) -> PathBuf {
    pki_dir.join(format!("plugins/{plugin_id}/node.cert.pem"))
}
#[must_use]
pub fn plugin_key_path(pki_dir: &Path, plugin_id: &str) -> PathBuf {
    pki_dir.join(format!("plugins/{plugin_id}/node.key.pem"))
}

/// CLI client cert — local-host identity for calling the REST API on `:12000`
/// over mTLS. CN is `cli.<host_cn>`; signed by the core CA at `ca.cert.pem`.
#[must_use]
pub fn cli_client_cert_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("client.cert.pem")
}
#[must_use]
pub fn cli_client_key_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("client.key.pem")
}

// ── REST server cert helpers ──────────────────────────────────────────────────

/// SANs for the REST server cert. Includes `localhost` and loopback IPs so that
/// browsers accessing `https://localhost:<port>` get a valid hostname match —
/// required for browsers to store cookies on connections with self-signed CAs.
fn rest_server_sans() -> Result<Vec<SanType>> {
    Ok(vec![
        SanType::DnsName("core.orca.local".try_into()?),
        SanType::DnsName("localhost".try_into()?),
        SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST)),
    ])
}

/// True if the REST server cert already has `localhost` as a DNS SAN.
/// Used at daemon startup to detect pre-upgrade certs that need re-issuance.
#[must_use]
pub fn rest_server_cert_has_localhost_san(cert_pem: &str) -> bool {
    cert_dns_names(cert_pem).is_some_and(|names| names.iter().any(|name| name == "localhost"))
}

#[must_use]
pub fn rest_server_cert_is_browser_compatible(cert_pem: &str) -> bool {
    use rustls_pemfile::certs;
    let mut reader = cert_pem.as_bytes();
    let Some(Ok(der)) = certs(&mut reader).next() else {
        return false;
    };
    let Ok(cert) = Certificate::from_der(der.as_ref()) else {
        return false;
    };
    let oid = cert
        .tbs_certificate()
        .subject_public_key_info()
        .algorithm
        .oid
        .to_string();
    oid != "1.3.101.112"
}

/// Re-issue the REST server cert under the existing CA. Called when the cert
/// lacks the `localhost` SAN (pre-upgrade cert) so the new SANs take effect
/// without requiring a full re-init.
pub fn refresh_rest_server_cert(pki_dir: &Path) -> Result<()> {
    let ca_cert_pem = read_pki_file(ca_cert_path(pki_dir))
        .context("CA cert not found; run `orca install` to initialize PKI")?;
    let ca_key_pem = read_key_file(ca_key_path(pki_dir))
        .context("CA key not found; run `orca install` to initialize PKI")?;
    let ca_key = KeyPair::from_pem(&ca_key_pem).context("parse CA key")?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key).context("build CA issuer for refresh")?;
    issue_rest_server_cert(pki_dir, &issuer)
}

/// Issue (or re-issue) the REST server cert under `issuer`. Atomic on disk.
fn issue_rest_server_cert(pki_dir: &Path, issuer: &Issuer<'_, KeyPair>) -> Result<()> {
    let server_key = gen_keypair_browser_tls()?;
    let mut server_params = CertificateParams::default();
    server_params.subject_alt_names = rest_server_sans()?;
    server_params.is_ca = IsCa::NoCa;
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    set_validity_days(&mut server_params, PEER_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-core");
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, "server");
        server_params.distinguished_name = dn;
    }
    let server_cert =
        signed_by(&mut server_params, &server_key, issuer).context("sign REST server cert")?;
    let server_dir = pki_dir.join("server");
    std::fs::create_dir_all(&server_dir)?;
    atomic_write_pem(&server_cert_path(pki_dir), &server_cert.pem())?;
    atomic_write_pem(&server_key_path(pki_dir), &server_key.serialize_pem())?;
    Ok(())
}

// ── Init ──────────────────────────────────────────────────────────────────────

/// Generate and persist the CA + server cert. Safe to call multiple times —
/// skips if `ca.cert.pem` already exists.
pub fn init(pki_dir: &Path) -> Result<()> {
    if ca_cert_path(pki_dir).exists() {
        return Ok(());
    }
    std::fs::create_dir_all(pki_dir)
        .with_context(|| format!("create pki dir {}", pki_dir.display()))?;

    // CA
    let ca_key = gen_keypair()?;
    let ca_key_pem = ca_key.serialize_pem();
    let mut ca_params = CertificateParams::new(Vec::<String>::new())?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    set_validity_days(&mut ca_params, CA_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-ca");
        dn.push(DnType::OrganizationName, "orca");
        ca_params.distinguished_name = dn;
    }
    let ca_cert = self_signed(&mut ca_params, &ca_key)?;

    write_pem(&ca_cert_path(pki_dir), &ca_cert.pem())?;
    write_pem(&ca_key_path(pki_dir), &ca_key_pem)?;

    // rcgen 0.14 split signing into a separate Issuer that owns the key.
    let issuer = Issuer::new(ca_params, ca_key);

    issue_rest_server_cert(pki_dir, &issuer)?;

    Ok(())
}

// ── Issue plugin cert ─────────────────────────────────────────────────────────

/// Issue a cert for `plugin_id` signed by the CA. Errors if the CA does not
/// exist — caller must run `init` first.
pub fn issue(pki_dir: &Path, plugin_id: &str, capability: Capability) -> Result<NodeBundle> {
    let ca_cert_pem = read_pki_file(ca_cert_path(pki_dir))
        .context("CA cert not found — run `orca pki ca-init` first")?;
    let ca_key_pem = read_key_file(ca_key_path(pki_dir))
        .context("CA key not found — run `orca pki ca-init` first")?;

    let ca_key = KeyPair::from_pem(&ca_key_pem)?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key)?;

    let dns_san = format!("{plugin_id}.plugin.orca.local");
    let plugin_key = gen_keypair()?;
    let mut params = CertificateParams::new(vec![dns_san])?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    set_validity_days(&mut params, PEER_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, plugin_id);
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, capability.as_str());
        params.distinguished_name = dn;
    }
    let plugin_cert = signed_by(&mut params, &plugin_key, &issuer)?;

    // Persist
    let plugin_dir = pki_dir.join(format!("plugins/{plugin_id}"));
    std::fs::create_dir_all(&plugin_dir)?;
    write_pem(&plugin_cert_path(pki_dir, plugin_id), &plugin_cert.pem())?;
    write_pem(
        &plugin_key_path(pki_dir, plugin_id),
        &plugin_key.serialize_pem(),
    )?;

    Ok(NodeBundle {
        cert_pem: plugin_cert.pem(),
        key_pem: plugin_key.serialize_pem(),
        ca_cert_pem,
    })
}

// ── Issue CLI client cert ────────────────────────────────────────────────────

pub fn issue_cli_client_cert(pki_dir: &Path, host_cn: &str) -> Result<NodeBundle> {
    let ca_cert_pem = read_pki_file(ca_cert_path(pki_dir))
        .context("CA cert not found — run `orca install` (which runs utils::pki::init) first")?;

    if cli_client_cert_path(pki_dir).exists() && cli_client_key_path(pki_dir).exists() {
        return Ok(NodeBundle {
            cert_pem: read_pki_file(cli_client_cert_path(pki_dir))?,
            key_pem: read_key_file(cli_client_key_path(pki_dir))?,
            ca_cert_pem,
        });
    }

    let ca_key_pem = read_key_file(ca_key_path(pki_dir))
        .context("CA key not found — this host cannot sign new CLI client certs")?;
    let ca_key = KeyPair::from_pem(&ca_key_pem)?;
    let issuer = ca_issuer(&ca_cert_pem, ca_key)?;

    let key = gen_keypair()?;
    let san = format!("cli.{host_cn}.orca.local");
    let mut params = CertificateParams::new(vec![san])?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    set_validity_days(&mut params, PEER_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, format!("cli.{host_cn}"));
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, "cli");
        params.distinguished_name = dn;
    }
    let cert = signed_by(&mut params, &key, &issuer)?;

    write_pem(&cli_client_cert_path(pki_dir), &cert.pem())?;
    write_pem(&cli_client_key_path(pki_dir), &key.serialize_pem())?;

    Ok(NodeBundle {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
        ca_cert_pem,
    })
}

/// Load the CLI client cert bundle if it exists. Returns `None` if either
/// `client.cert.pem` or `client.key.pem` is missing — caller decides whether
/// to attempt issuance or fall back to bearer-token auth.
#[must_use]
pub fn load_cli_client(pki_dir: &Path) -> Option<NodeBundle> {
    let cert_pem = read_pki_file(cli_client_cert_path(pki_dir)).ok()?;
    let key_pem = read_key_file(cli_client_key_path(pki_dir)).ok()?;
    let ca_cert_pem = read_pki_file(ca_cert_path(pki_dir)).ok()?;
    Some(NodeBundle {
        cert_pem,
        key_pem,
        ca_cert_pem,
    })
}

// ── Load ──────────────────────────────────────────────────────────────────────

/// Load the server's TLS material (cert chain + key + CA cert) from disk.
pub fn load_server(pki_dir: &Path) -> Result<NodeBundle> {
    Ok(NodeBundle {
        cert_pem: read_pki_file(server_cert_path(pki_dir))
            .context("server cert not found — run `orca pki ca-init`")?,
        key_pem: read_key_file(server_key_path(pki_dir))
            .context("server key not found — run `orca pki ca-init`")?,
        ca_cert_pem: read_pki_file(ca_cert_path(pki_dir))
            .context("CA cert not found — run `orca pki ca-init`")?,
    })
}

/// Load a plugin's TLS material from disk.
pub fn load_plugin(pki_dir: &Path, plugin_id: &str) -> Result<NodeBundle> {
    Ok(NodeBundle {
        cert_pem: read_pki_file(plugin_cert_path(pki_dir, plugin_id)).with_context(|| {
            format!("plugin cert not found for '{plugin_id}' — run `orca pki issue {plugin_id}`")
        })?,
        key_pem: read_key_file(plugin_key_path(pki_dir, plugin_id))
            .with_context(|| format!("plugin key not found for '{plugin_id}'"))?,
        ca_cert_pem: read_pki_file(ca_cert_path(pki_dir))
            .context("CA cert not found — run `orca pki ca-init`")?,
    })
}

// ── rustls helpers ────────────────────────────────────────────────────────────

fn parse_private_key(
    key_pem: &str,
) -> Result<Zeroizing<rustls::pki_types::PrivateKeyDer<'static>>> {
    rustls_pemfile::private_key(&mut key_pem.as_bytes())
        .context("parsing private key")?
        .context("no private key found in PEM")
        .map(Zeroizing::new)
}

pub fn parse_cert_chain(cert_pem: &str) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>> {
    rustls_pemfile::certs(&mut cert_pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("parsing cert chain")
}

pub fn certified_key(cert_pem: &str, key_pem: &str) -> Result<Arc<rustls::sign::CertifiedKey>> {
    let chain = parse_cert_chain(cert_pem)?;
    let key = parse_private_key(key_pem)?;
    let signing =
        rustls::crypto::aws_lc_rs::sign::any_supported_type(&key).context("load private key")?;
    let certified = rustls::sign::CertifiedKey::new(chain, signing);
    match certified.keys_match() {
        Ok(()) | Err(rustls::Error::InconsistentKeys(rustls::InconsistentKeys::Unknown)) => {
            Ok(Arc::new(certified))
        }
        Err(e) => Err(anyhow::Error::new(e).context("certificate does not match its private key")),
    }
}

#[must_use]
pub fn single_cert_resolver(
    certified: Arc<rustls::sign::CertifiedKey>,
) -> Arc<rustls::sign::SingleCertAndKey> {
    Arc::new(rustls::sign::SingleCertAndKey::from(certified))
}

/// Build a `RootCertStore` containing the CA cert.
pub fn ca_root_store(ca_cert_pem: &str) -> Result<rustls::RootCertStore> {
    use rustls_pemfile::certs;

    let mut store = rustls::RootCertStore::empty();
    for der in certs(&mut ca_cert_pem.as_bytes()) {
        store.add(der.context("parsing CA cert")?)?;
    }
    Ok(store)
}

// ── List ──────────────────────────────────────────────────────────────────────

/// Names of all issued plugin certs in the PKI directory.
#[must_use]
pub fn list_plugins(pki_dir: &Path) -> Vec<String> {
    let plugins_dir = pki_dir.join("plugins");
    std::fs::read_dir(&plugins_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

// ── Peer cert introspection ───────────────────────────────────────────────────

/// Extract the Subject Common Name from a DER-encoded leaf cert.
///
/// The plugin host calls this on the peer's leaf cert during the mTLS
/// handshake, then binds the resulting CN to the connection. Plugins are
/// then forced to identify as their cert's CN in `orca/hello`, closing the
/// trust gap where any cert signed by the orca CA could claim any plugin id.
pub fn peer_common_name(cert_der: &[u8]) -> Result<String> {
    let cert = parse_cert(cert_der).context("parse peer cert DER")?;
    let cn = cert
        .tbs_certificate()
        .subject()
        .common_name()
        .context("parse peer cert Subject CN")?
        .context("peer cert has no Subject CN")?;
    Ok(cn.value().into_owned())
}

// ── Bootstrap signing key (mesh pre-join channel) ─────────────────────────────
//
// Every orca generates a per-host Ed25519 keypair on first boot, persisted as
// PKCS8 PEM under `<pki_dir>/bootstrap.{key,pub}.pem`. It is INDEPENDENT of
// the mesh CA — it exists precisely so a brand-new orca with no CA can still
// have a cryptographic identity over the mesh/offer + mesh/join-confirm wire.
//
// The same key also backs the self-signed TLS cert presented on the
// `mesh-bootstrap.orca.local` SNI, so a joiner's verification reduces to:
// "mDNS-advertised fingerprint == bootstrap-TLS cert fingerprint == frame
// signer pubkey." One identity, one fingerprint to verify, no separate trust
// anchors.

#[must_use]
pub fn bootstrap_key_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("bootstrap.key.pem")
}
#[must_use]
pub fn bootstrap_pub_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("bootstrap.pub.pem")
}

/// Load the bootstrap signing key, generating it on first call. Idempotent.
pub type BootstrapKey = ed25519_dalek::SigningKey;

pub fn load_or_init_bootstrap_key(pki_dir: &Path) -> Result<BootstrapKey> {
    use ed25519_dalek::SigningKey;
    use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
    use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};

    let key_path = bootstrap_key_path(pki_dir);
    if key_path.exists() {
        let pem = read_key_file(&key_path).context("read bootstrap key")?;
        let signing = SigningKey::from_pkcs8_pem(&pem).context("parse bootstrap key PEM")?;
        return Ok(signing);
    }

    std::fs::create_dir_all(pki_dir)
        .with_context(|| format!("create pki dir {}", pki_dir.display()))?;

    let mut seed = [0u8; 32];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut seed);
    let signing = SigningKey::from_bytes(&seed);

    let key_pem = signing
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| anyhow::anyhow!("encode bootstrap key: {e}"))?
        .to_string();
    write_pem(&key_path, &key_pem)?;

    let pub_pem = signing
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .map_err(|e| anyhow::anyhow!("encode bootstrap pub: {e}"))?;
    write_pem(&bootstrap_pub_path(pki_dir), &pub_pem)?;

    Ok(signing)
}

#[must_use]
pub fn bootstrap_pubkey_fingerprint(verifying: &ed25519_dalek::VerifyingKey) -> String {
    let mut h = Sha256::new();
    h.update(verifying.as_bytes());
    hex_prefix(&h.finalize())
}

fn hex_prefix(digest: &[u8]) -> String {
    crate::hash::hex_encode(digest.get(..16).unwrap_or(digest))
}

// ── Bootstrap TLS cert (self-signed, backed by the bootstrap key) ────────────

/// SNI of the pre-pairing bootstrap surface (no client cert by design).
pub const MESH_BOOTSTRAP_SAN: &str = "mesh-bootstrap.orca.local";

#[must_use]
pub fn bootstrap_cert_path(pki_dir: &Path) -> PathBuf {
    pki_dir.join("bootstrap.cert.pem")
}

pub fn load_or_init_bootstrap_cert(pki_dir: &Path) -> Result<(String, Zeroizing<String>)> {
    let cert_path = bootstrap_cert_path(pki_dir);
    let key_path = bootstrap_key_path(pki_dir);

    // Ensure the key exists; the cert without the key would be useless.
    load_or_init_bootstrap_key(pki_dir)?;
    let key_pem = read_key_file(&key_path).context("read bootstrap key")?;

    if cert_path.exists() {
        let cert_pem = read_pki_file(&cert_path).context("read bootstrap cert")?;
        return Ok((cert_pem, key_pem));
    }

    let kp = KeyPair::from_pem(&key_pem).context("load bootstrap key as rcgen KeyPair")?;
    let mut params = CertificateParams::new(mesh_bootstrap_sans())?;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    set_validity_days(&mut params, BOOTSTRAP_CERT_VALIDITY_DAYS);
    {
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "orca-mesh-bootstrap");
        dn.push(DnType::OrganizationName, "orca");
        params.distinguished_name = dn;
    }
    let cert = self_signed(&mut params, &kp).context("self-sign bootstrap cert")?;
    let cert_pem = cert.pem();
    write_pem(&cert_path, &cert_pem)?;
    Ok((cert_pem, key_pem))
}

#[must_use]
pub fn pinned_bootstrap_verifier(
    expected_fp: String,
) -> Arc<dyn rustls::client::danger::ServerCertVerifier> {
    Arc::new(PinnedFpVerifier { expected_fp })
}

pub fn capturing_bootstrap_verifier(
    captured: Arc<std::sync::Mutex<Option<String>>>,
) -> Arc<dyn rustls::client::danger::ServerCertVerifier> {
    Arc::new(CapturingFpVerifier {
        captured,
        ca_pin: None,
    })
}

pub fn ca_pinned_capturing_bootstrap_verifier(
    captured: Arc<std::sync::Mutex<Option<String>>>,
    ca_pin: String,
) -> Arc<dyn rustls::client::danger::ServerCertVerifier> {
    Arc::new(CapturingFpVerifier {
        captured,
        ca_pin: Some(ca_pin),
    })
}

#[must_use]
pub fn mesh_ca_pin_der(cert_der: &[u8]) -> String {
    crate::hash::sha256_hex(cert_der)
}

pub fn mesh_ca_pin(cert_pem: &str) -> Result<String> {
    Ok(mesh_ca_pin_der(first_cert_der(cert_pem)?.as_ref()))
}

fn bootstrap_attestation_message(bootstrap_fp: &str) -> Vec<u8> {
    format!("orca-mesh-bootstrap-attest:{bootstrap_fp}").into_bytes()
}

pub fn attest_bootstrap_fp(pki_dir: &Path, bootstrap_fp: &str) -> Result<String> {
    sign_with_mesh_ca(pki_dir, &bootstrap_attestation_message(bootstrap_fp))
}

pub fn verify_bootstrap_attestation(
    ca_cert_pem: &str,
    bootstrap_fp: &str,
    signature_b64: &str,
) -> Result<()> {
    verify_mesh_ca_signature(
        ca_cert_pem,
        &bootstrap_attestation_message(bootstrap_fp),
        signature_b64,
    )
    .context("mesh CA attestation of the bootstrap key did not verify")
}

pub fn sign_with_mesh_ca(pki_dir: &Path, message: &[u8]) -> Result<String> {
    let key_pem = read_key_file(mesh_ca_key_path(pki_dir)).context("read mesh CA key")?;
    sign_with_ca_key_pem(&key_pem, message)
}

pub fn sign_with_ca_key_pem(key_pem: &str, message: &[u8]) -> Result<String> {
    use ed25519_dalek::Signer;
    let signing = signing_key_from_pem(key_pem).context("parse mesh CA key PEM")?;
    Ok(crate::encoding::base64_encode(
        &signing.sign(message).to_bytes(),
    ))
}

pub fn verify_mesh_ca_signature(
    ca_cert_pem: &str,
    message: &[u8],
    signature_b64: &str,
) -> Result<()> {
    use ed25519_dalek::Verifier;
    let vk = mesh_ca_verifying_key(ca_cert_pem)?;
    let sig_bytes = crate::encoding::base64_decode(signature_b64).context("decode signature")?;
    let sig_arr: [u8; 64] = sig_bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    vk.verify(message, &ed25519_dalek::Signature::from_bytes(&sig_arr))
        .context("mesh CA signature did not verify")
}

pub fn mesh_ca_verifying_key(ca_cert_pem: &str) -> Result<ed25519_dalek::VerifyingKey> {
    let der = first_cert_der(ca_cert_pem)?;
    let cert = parse_cert(der.as_ref()).context("parse mesh CA cert")?;
    let pk: [u8; 32] = public_key_bytes(&cert)
        .try_into()
        .map_err(|_| anyhow::anyhow!("mesh CA key is not Ed25519"))?;
    ed25519_dalek::VerifyingKey::from_bytes(&pk).context("parse mesh CA pubkey")
}

#[derive(Debug)]
struct CapturingFpVerifier {
    captured: Arc<std::sync::Mutex<Option<String>>>,
    ca_pin: Option<String>,
}

impl rustls::client::danger::ServerCertVerifier for CapturingFpVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if let Some(pin) = &self.ca_pin
            && !intermediates
                .iter()
                .any(|c| mesh_ca_pin_der(c.as_ref()) == *pin)
        {
            return Err(rustls::Error::General(
                "inviter's mesh CA does not match the join token".into(),
            ));
        }
        let fp = spki_fingerprint_der(end_entity.as_ref())
            .map_err(|e| rustls::Error::General(format!("extract SPKI fp from cert: {e}")))?;
        if let Ok(mut slot) = self.captured.lock() {
            *slot = Some(fp);
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOfferedOrEnabled,
        ))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_bootstrap_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        bootstrap_signature_algorithms().supported_schemes()
    }
}

fn bootstrap_signature_algorithms() -> rustls::crypto::WebPkiSupportedAlgorithms {
    crate::tls::crypto_provider().signature_verification_algorithms
}

fn verify_bootstrap_tls13_signature(
    message: &[u8],
    cert: &rustls::pki_types::CertificateDer<'_>,
    dss: &rustls::DigitallySignedStruct,
) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls13_signature(message, cert, dss, &bootstrap_signature_algorithms())
}

#[derive(Debug)]
struct PinnedFpVerifier {
    expected_fp: String,
}

impl rustls::client::danger::ServerCertVerifier for PinnedFpVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = spki_fingerprint_der(end_entity.as_ref())
            .map_err(|e| rustls::Error::General(format!("extract SPKI fp from cert: {e}")))?;
        if actual == self.expected_fp {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "pinned bootstrap pubkey mismatch: expected {} got {}",
                self.expected_fp, actual
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOfferedOrEnabled,
        ))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_bootstrap_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        bootstrap_signature_algorithms().supported_schemes()
    }
}

pub fn spki_fingerprint_der(cert_der: &[u8]) -> Result<String> {
    let cert = parse_cert(cert_der).context("parse cert DER for SPKI")?;
    let mut h = Sha256::new();
    h.update(public_key_bytes(&cert));
    Ok(hex_prefix(&h.finalize()))
}

// ── Signed envelope (application-layer authentication for bootstrap wire) ────
//
// The bootstrap SNI lets a no-cert client connect, so the server has no TLS
// identity for the caller. We wrap the JSON-RPC body in a signed envelope so
// the receiver can prove who sent it: an Ed25519 signature over the
// canonical-JSON payload + the signer's pubkey for fp lookup.
//
// Flow:
//   mesh/offer    — inviter signs, joiner verifies signer fp against the
//                  inviter's mDNS-advertised pubkey (or any prior pinned fp).
//   mesh/join-confirm — joiner signs, inviter verifies signer fp against the
//                  peer_pubkey_fp on the pending offer.

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SignedEnvelope {
    /// Canonical JSON of the payload body. We serialize once and sign that
    /// exact byte sequence so verification doesn't re-serialize and risk a
    /// byte-difference.
    pub payload: String,
    /// Ed25519 verifying key (32 raw bytes), base64 standard.
    pub signer_pubkey_b64: String,
    /// Ed25519 signature (64 raw bytes), base64 standard.
    pub signature_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BoundEnvelope>,
}

pub const BOUND_ENVELOPE_MAX_TTL_SECS: i64 = 300;
pub const BOUND_ENVELOPE_SKEW_SECS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BoundEnvelope {
    pub method: String,
    pub sender: String,
    pub receiver: String,
    pub nonce: String,
    pub expires_at: i64,
    pub payload_sha256: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, Copy)]
pub struct EnvelopeRoute<'a> {
    pub method: &'a str,
    pub sender: &'a str,
    pub receiver: &'a str,
}

impl BoundEnvelope {
    #[must_use]
    pub fn sign(
        signing: &ed25519_dalek::SigningKey,
        route: EnvelopeRoute<'_>,
        nonce: &str,
        expires_at: i64,
        payload: &[u8],
    ) -> Self {
        use ed25519_dalek::Signer;
        let mut b = Self {
            method: route.method.to_owned(),
            sender: route.sender.to_owned(),
            receiver: route.receiver.to_owned(),
            nonce: nonce.to_owned(),
            expires_at,
            payload_sha256: crate::hash::sha256_hex(payload),
            signature_b64: String::new(),
        };
        b.signature_b64 = crate::encoding::base64_encode(&signing.sign(&b.canonical()).to_bytes());
        b
    }

    pub fn verify(
        &self,
        verifying: &ed25519_dalek::VerifyingKey,
        route: EnvelopeRoute<'_>,
        payload: &[u8],
        now: i64,
    ) -> Result<()> {
        use ed25519_dalek::Verifier;
        anyhow::ensure!(
            self.method == route.method,
            "bound envelope is for another method"
        );
        anyhow::ensure!(
            self.sender == route.sender,
            "bound envelope is from another sender"
        );
        anyhow::ensure!(
            self.receiver == route.receiver,
            "bound envelope is for another receiver"
        );
        anyhow::ensure!(
            uuid::Uuid::try_parse(&self.nonce).is_ok(),
            "bound envelope nonce is invalid"
        );
        anyhow::ensure!(
            self.expires_at > now
                && self.expires_at - now <= BOUND_ENVELOPE_MAX_TTL_SECS + BOUND_ENVELOPE_SKEW_SECS,
            "bound envelope is expired or not yet valid"
        );
        anyhow::ensure!(
            self.payload_sha256 == crate::hash::sha256_hex(payload),
            "bound envelope payload does not match its hash"
        );
        let sig_bytes =
            crate::encoding::base64_decode(&self.signature_b64).context("decode signature")?;
        let sig_arr: [u8; 64] = sig_bytes
            .as_slice()
            .try_into()
            .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
        verifying
            .verify(
                &self.canonical(),
                &ed25519_dalek::Signature::from_bytes(&sig_arr),
            )
            .context("bound envelope signature did not verify")
    }

    fn canonical(&self) -> Vec<u8> {
        canonical_fields(&[
            "orca-bound-envelope-v1",
            &self.method,
            &self.sender,
            &self.receiver,
            &self.nonce,
            &self.expires_at.to_string(),
            &self.payload_sha256,
        ])
    }
}

/// Length-prefixed (u32 big-endian) concatenation of `fields`; no field can
/// shift a boundary.
#[must_use]
pub fn canonical_fields(fields: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        out.extend_from_slice(&u32::try_from(field.len()).unwrap_or(u32::MAX).to_be_bytes());
        out.extend_from_slice(field.as_bytes());
    }
    out
}

/// Sign a mesh-CA record (registry entry, policy) over its canonical fields.
pub fn sign_ca_record(ca_key_pem: &str, fields: &[&str]) -> Result<String> {
    sign_with_ca_key_pem(ca_key_pem, &canonical_fields(fields))
}

pub fn verify_ca_record(ca_cert_pem: &str, fields: &[&str], signature_b64: &str) -> Result<()> {
    verify_mesh_ca_signature(ca_cert_pem, &canonical_fields(fields), signature_b64)
}

const RECEIVER_TIME_TAG: &str = "[receiver_time=";

/// Tag a refusal with the receiver's clock so the sender can retry with the
/// measured offset.
#[must_use]
pub fn with_receiver_time(message: &str, now: i64) -> String {
    format!("{message} {RECEIVER_TIME_TAG}{now}]")
}

#[must_use]
pub fn receiver_time_in(message: &str) -> Option<i64> {
    let start = message.rfind(RECEIVER_TIME_TAG)? + RECEIVER_TIME_TAG.len();
    let (value, _) = message.get(start..)?.split_once(']')?;
    value.parse().ok()
}

pub fn sign_bound_envelope<T: serde::Serialize>(
    signing: &ed25519_dalek::SigningKey,
    body: &T,
    route: EnvelopeRoute<'_>,
    nonce: &str,
    expires_at: i64,
) -> Result<SignedEnvelope> {
    let mut env = sign_envelope(signing, body)?;
    env.binding = Some(BoundEnvelope::sign(
        signing,
        route,
        nonce,
        expires_at,
        env.payload.as_bytes(),
    ));
    Ok(env)
}

pub fn verify_bound_envelope<'a, T: serde::de::DeserializeOwned>(
    env: &'a SignedEnvelope,
    method: &str,
    sender: &str,
    receiver: &str,
    now: i64,
) -> Result<(T, ed25519_dalek::VerifyingKey, &'a BoundEnvelope)> {
    let (body, verifying) = verify_envelope::<T>(env)?;
    let binding = env
        .binding
        .as_ref()
        .context("envelope is not bound to a receiver and nonce")?;
    binding.verify(
        &verifying,
        EnvelopeRoute {
            method,
            sender,
            receiver,
        },
        env.payload.as_bytes(),
        now,
    )?;
    Ok((body, verifying, binding))
}

pub fn signing_key_from_pem(key_pem: &str) -> Result<ed25519_dalek::SigningKey> {
    use ed25519_dalek::pkcs8::DecodePrivateKey;
    ed25519_dalek::SigningKey::from_pkcs8_pem(key_pem).context("parse Ed25519 key PEM")
}

pub fn sign_envelope<T: serde::Serialize>(
    signing: &ed25519_dalek::SigningKey,
    body: &T,
) -> Result<SignedEnvelope> {
    use ed25519_dalek::Signer;
    let payload = serde_json::to_string(body).context("serialize envelope payload")?;
    let sig = signing.sign(payload.as_bytes());
    Ok(SignedEnvelope {
        payload,
        signer_pubkey_b64: crate::encoding::base64_encode(signing.verifying_key().as_bytes()),
        signature_b64: crate::encoding::base64_encode(&sig.to_bytes()),
        binding: None,
    })
}

/// Verify and decode a signed envelope. Returns the decoded body plus the
/// signer's verifying key (so the caller can compute its fp and check it
/// against an expected value).
pub fn verify_envelope<T: serde::de::DeserializeOwned>(
    env: &SignedEnvelope,
) -> Result<(T, ed25519_dalek::VerifyingKey)> {
    use ed25519_dalek::Verifier;

    let pk_bytes =
        crate::encoding::base64_decode(&env.signer_pubkey_b64).context("decode signer pubkey")?;
    let pk_arr: [u8; 32] = pk_bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("signer pubkey must be 32 bytes (got {})", pk_bytes.len()))?;
    let verifying =
        ed25519_dalek::VerifyingKey::from_bytes(&pk_arr).context("parse signer pubkey")?;

    let sig_bytes =
        crate::encoding::base64_decode(&env.signature_b64).context("decode signature")?;
    let sig_arr: [u8; 64] = sig_bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes (got {})", sig_bytes.len()))?;
    let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);

    verifying
        .verify(env.payload.as_bytes(), &sig)
        .context("envelope signature did not verify")?;

    let body: T = serde_json::from_str(&env.payload).context("parse envelope payload")?;
    Ok((body, verifying))
}

// ── Cert fingerprint (display) ───────────────────────────────────────────────

/// Standard `openssl x509 -fingerprint -sha256` format: uppercase colon-hex
/// of `SHA-256(cert DER)`. Used for the bootstrap-TLS cert pinning check and
/// for human-visible identity strings.
pub fn cert_fingerprint(cert_pem: &str) -> Result<String> {
    use rustls_pemfile::certs;
    let mut reader = cert_pem.as_bytes();
    let der = certs(&mut reader)
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")?;
    let mut h = Sha256::new();
    h.update(&der);
    Ok(h.finalize()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":"))
}

/// Structured snapshot of one PEM-encoded cert. CN comes from the subject's
/// commonName; falls back to the empty string when absent.
#[derive(Debug, Clone)]
pub struct CertSummary {
    pub cn: String,
    pub fingerprint: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub days_remaining: i64,
}

pub fn cert_summary(cert_pem: &str) -> Result<CertSummary> {
    use rustls_pemfile::certs;
    let mut reader = cert_pem.as_bytes();
    let der = certs(&mut reader)
        .next()
        .context("no certificate in PEM")?
        .context("parse cert DER")?;
    let cert = parse_cert(der.as_ref())?;
    let tbs = cert.tbs_certificate();
    let cn = tbs
        .subject()
        .common_name()
        .ok()
        .flatten()
        .map(|c| c.value().into_owned())
        .unwrap_or_default();
    let issued_at = unix_secs(tbs.validity().not_before)?;
    let expires_at = unix_secs(tbs.validity().not_after)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let days_remaining = (expires_at - now) / 86_400;
    let fingerprint = cert_fingerprint(cert_pem)?;
    Ok(CertSummary {
        cn,
        fingerprint,
        issued_at,
        expires_at,
        days_remaining,
    })
}

// ── Address parsing ──────────────────────────────────────────────────────────

/// Parse `host[:port]` with sensible support for bare hostnames, IPv4
/// literals, and bracketed IPv6 (`[::1]:12002`). Returns `(host, port)`.
/// `default_port` is used when the input has no `:port` suffix.
///
/// Single chokepoint so the wire path, CLI args, and mDNS records all agree
/// on the grammar.
pub fn parse_peer_addr(s: &str, default_port: u16) -> Result<(String, u16)> {
    let s = s.trim();
    anyhow::ensure!(!s.is_empty(), "empty peer address");

    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .context("malformed IPv6 literal — missing ']'")?;
        anyhow::ensure!(!host.is_empty(), "empty IPv6 host");
        let port = if after.is_empty() {
            default_port
        } else if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().context("invalid port")?
        } else {
            anyhow::bail!("unexpected characters after IPv6 literal: {after}");
        };
        return Ok((host.to_owned(), port));
    }

    let colon_count = s.chars().filter(|c| *c == ':').count();
    match s.rsplit_once(':').filter(|_| colon_count == 1) {
        Some((h, p)) => {
            anyhow::ensure!(!h.is_empty(), "empty host");
            Ok((h.to_owned(), p.parse::<u16>().context("invalid port")?))
        }
        None => Ok((s.to_owned(), default_port)),
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn write_pem(path: &Path, pem: &str) -> Result<()> {
    atomic_write_pem(path, pem)
}

/// Reads a PKI file, refusing to follow a symlink at `path`.
pub fn read_pki_file(path: impl AsRef<Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let f = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return std::io::Error::new(
                e.kind(),
                format!("{}: symlinked PKI files are refused", path.display()),
            );
        }
        e
    })?;
    std::io::read_to_string(f)
}

pub fn read_key_file(path: impl AsRef<Path>) -> std::io::Result<Zeroizing<String>> {
    read_pki_file(path).map(Zeroizing::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bootstrap_key_written_by_dalek_2_still_loads_and_verifies() {
        use ed25519_dalek::Verifier;
        let unhex = |s: &str| -> Vec<u8> {
            s.as_bytes()
                .chunks(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect()
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            bootstrap_key_path(dir.path()),
            "-----BEGIN PRIVATE KEY-----\n\
             MFECAQEwBQYDK2VwBCIEIEzNCJso/5banbbDRuwRTg9bijGfNaumJNqM9u1PuKb7\n\
             gSEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=\n\
             -----END PRIVATE KEY-----\n",
        )
        .unwrap();
        let signing = load_or_init_bootstrap_key(dir.path()).unwrap();
        let public = unhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
        assert_eq!(
            signing.verifying_key().as_bytes().as_slice(),
            public.as_slice()
        );
        let signed_by_dalek_2 = unhex(
            "8ba937cb06085f751b7d19f1e53ddc41ccb3d53d0e05e6503b923c808889c289\
             e5038b03527e1d20d9e73d828ac126f64e2780160109d34124e95eaa01bf2407",
        );
        let signature = ed25519_dalek::Signature::from_slice(&signed_by_dalek_2).unwrap();
        assert!(
            signing
                .verifying_key()
                .verify(b"orca bootstrap", &signature)
                .is_ok()
        );
    }

    const BOUND_NOW: i64 = 1_800_000_000;
    const BOUND_NONCE: &str = "019f0000-0000-7000-8000-000000000001";

    fn bound_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[7u8; 32])
    }

    fn bound(body: &str) -> SignedEnvelope {
        sign_bound_envelope(
            &bound_key(),
            &body,
            EnvelopeRoute {
                method: "m/x",
                sender: "alice",
                receiver: "bob",
            },
            BOUND_NONCE,
            BOUND_NOW + 60,
        )
        .unwrap()
    }

    fn check(env: &SignedEnvelope, method: &str, receiver: &str, now: i64) -> Result<String> {
        verify_bound_envelope::<String>(env, method, "alice", receiver, now).map(|(b, _, _)| b)
    }

    #[test]
    fn a_bound_envelope_verifies_for_its_binding() {
        let env = bound("hi");
        assert_eq!(check(&env, "m/x", "bob", BOUND_NOW).unwrap(), "hi");
        let old: (String, _) = verify_envelope(&env).unwrap();
        assert_eq!(old.0, "hi");
    }

    #[test]
    fn a_bound_envelope_refuses_a_wrong_receiver_method_or_sender() {
        let env = bound("hi");
        assert!(check(&env, "m/x", "carol", BOUND_NOW).is_err());
        assert!(check(&env, "m/y", "bob", BOUND_NOW).is_err());
        assert!(verify_bound_envelope::<String>(&env, "m/x", "mallory", "bob", BOUND_NOW).is_err());
    }

    #[test]
    fn a_bound_envelope_refuses_expiry_and_far_future() {
        let env = bound("hi");
        assert!(check(&env, "m/x", "bob", BOUND_NOW + 61).is_err());
        let far = sign_bound_envelope(
            &bound_key(),
            &"hi",
            EnvelopeRoute {
                method: "m/x",
                sender: "alice",
                receiver: "bob",
            },
            BOUND_NONCE,
            BOUND_NOW + BOUND_ENVELOPE_MAX_TTL_SECS * 2,
        )
        .unwrap();
        assert!(check(&far, "m/x", "bob", BOUND_NOW).is_err());
    }

    #[test]
    fn a_bound_envelope_refuses_a_tampered_payload_or_binding() {
        let mut env = bound("hi");
        env.payload = "\"ho\"".into();
        assert!(check(&env, "m/x", "bob", BOUND_NOW).is_err());
        let mut env = bound("hi");
        env.binding.as_mut().unwrap().receiver = "carol".into();
        assert!(check(&env, "m/x", "carol", BOUND_NOW).is_err());
        let mut env = bound("hi");
        env.binding.as_mut().unwrap().expires_at += 1;
        assert!(check(&env, "m/x", "bob", BOUND_NOW).is_err());
    }

    #[test]
    fn an_unbound_envelope_is_refused() {
        let env = sign_envelope(&bound_key(), &"hi").unwrap();
        let err = check(&env, "m/x", "bob", BOUND_NOW).unwrap_err();
        assert!(err.to_string().contains("not bound"), "{err}");
    }

    #[test]
    fn receiver_time_round_trips_through_a_refusal() {
        let msg = with_receiver_time("refused: expired", 1_800_000_123);
        assert_eq!(
            receiver_time_in(&format!("rpc: {msg}")),
            Some(1_800_000_123)
        );
        assert_eq!(receiver_time_in("refused"), None);
    }

    #[test]
    fn a_ca_record_verifies_only_for_its_fields() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "h").unwrap();
        let (cert, key) = export_mesh_ca_keypair(dir.path()).unwrap();
        let sig = sign_ca_record(&key, &["registry", "m1", "granted", "5"]).unwrap();
        verify_ca_record(&cert, &["registry", "m1", "granted", "5"], &sig).unwrap();
        assert!(verify_ca_record(&cert, &["registry", "m1", "revoked", "5"], &sig).is_err());
    }

    #[test]
    fn bound_encoding_is_unambiguous_across_field_boundaries() {
        let a = BoundEnvelope::sign(
            &bound_key(),
            EnvelopeRoute {
                method: "a:b",
                sender: "c",
                receiver: "d",
            },
            BOUND_NONCE,
            1,
            b"p",
        );
        let b = BoundEnvelope::sign(
            &bound_key(),
            EnvelopeRoute {
                method: "a",
                sender: "b:c",
                receiver: "d",
            },
            BOUND_NONCE,
            1,
            b"p",
        );
        assert_ne!(a.canonical(), b.canonical());
    }

    #[cfg(unix)]
    #[test]
    fn write_pem_creates_owner_only_files_on_first_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for name in ["ca.cert.pem", "ca.key.pem"] {
            let path = dir.path().join(name);
            write_pem(&path, "x").unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_pki_file_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.pem");
        std::fs::write(&real, "pem").unwrap();
        let link = dir.path().join("link.pem");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(read_pki_file(&real).unwrap(), "pem");
        let err = read_pki_file(&link).unwrap_err().to_string();
        assert!(err.contains("link.pem"), "got: {err}");
        assert!(
            err.contains("symlinked PKI files are refused"),
            "got: {err}"
        );
        init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let ca = mesh_ca_cert_path(dir.path());
        let moved = dir.path().join("moved.pem");
        std::fs::rename(&ca, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &ca).unwrap();
        assert!(export_mesh_ca_keypair(dir.path()).is_err());
    }

    #[test]
    fn ensure_valid_ca_cert_accepts_a_ca_and_refuses_a_leaf_or_out_of_validity() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let (ca, _) = export_mesh_ca_keypair(dir.path()).unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        ensure_valid_ca_cert(&ca, now).unwrap();
        let err = ensure_valid_ca_cert(&ca, i64::from(i32::MAX) * 4).unwrap_err();
        assert!(err.to_string().contains("validity"), "got: {err}");
        let err = ensure_valid_ca_cert(&ca, 0).unwrap_err();
        assert!(err.to_string().contains("validity"), "got: {err}");
        let (leaf, _) = load_or_init_bootstrap_cert(dir.path()).unwrap();
        let err = ensure_valid_ca_cert(&leaf, now).unwrap_err();
        assert!(err.to_string().contains("not a CA"), "got: {err}");
    }

    #[test]
    fn init_and_issue_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();

        init(pki).unwrap();
        assert!(ca_cert_path(pki).exists());
        assert!(ca_key_path(pki).exists());
        assert!(server_cert_path(pki).exists());
        assert!(server_key_path(pki).exists());

        let bundle = issue(pki, "my-plugin", Capability::General).unwrap();
        assert!(!bundle.cert_pem.is_empty());
        assert!(!bundle.key_pem.is_empty());
        assert!(!bundle.ca_cert_pem.is_empty());

        assert!(plugin_cert_path(pki, "my-plugin").exists());
        assert!(plugin_key_path(pki, "my-plugin").exists());
    }

    #[test]
    fn init_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init(pki).unwrap();
        let ca_content = std::fs::read(ca_cert_path(pki)).unwrap();
        init(pki).unwrap(); // second call is a no-op
        assert_eq!(ca_content, std::fs::read(ca_cert_path(pki)).unwrap());
    }

    #[test]
    fn issue_fails_without_ca() {
        let dir = tempfile::tempdir().unwrap();
        let result = issue(dir.path(), "my-plugin", Capability::General);
        assert!(result.is_err());
    }

    #[test]
    fn list_plugins_returns_ids() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init(pki).unwrap();
        issue(pki, "plugin-a", Capability::General).unwrap();
        issue(pki, "plugin-b", Capability::Sensitive).unwrap();
        let mut ids = list_plugins(pki);
        ids.sort();
        assert_eq!(ids, vec!["plugin-a", "plugin-b"]);
    }

    #[test]
    fn certified_key_loads_a_matching_pair_and_refuses_a_mismatched_key() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init(pki).unwrap();
        let bundle = load_server(pki).unwrap();
        assert!(
            !certified_key(&bundle.cert_pem, &bundle.key_pem)
                .unwrap()
                .cert
                .is_empty()
        );
        let other = KeyPair::generate_p256().unwrap().serialize_pem();
        assert!(certified_key(&bundle.cert_pem, &other).is_err());
    }

    #[test]
    fn serialize_pem_matches_the_pem_crate_and_round_trips() {
        for key in [
            KeyPair::generate_ed25519().unwrap(),
            KeyPair::generate_p256().unwrap(),
        ] {
            let block = pem::Pem::new("PRIVATE KEY", key.serialize_der().to_vec());
            let encoded = key.serialize_pem();
            assert_eq!(*encoded, pem::encode(&block));
            assert_eq!(encoded.capacity(), encoded.len());
            let reloaded = KeyPair::from_pem(&encoded).unwrap();
            assert_eq!(*reloaded.serialize_der(), *key.serialize_der());
        }
    }

    #[test]
    fn bootstrap_key_generates_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        let k1 = load_or_init_bootstrap_key(pki).unwrap();
        assert!(bootstrap_key_path(pki).exists());
        assert!(bootstrap_pub_path(pki).exists());
        let k2 = load_or_init_bootstrap_key(pki).unwrap();
        assert_eq!(
            k1.to_bytes(),
            k2.to_bytes(),
            "second load must return same key"
        );
    }

    #[test]
    fn bootstrap_fingerprint_is_stable_and_hex() {
        let dir = tempfile::tempdir().unwrap();
        let k = load_or_init_bootstrap_key(dir.path()).unwrap();
        let fp = bootstrap_pubkey_fingerprint(&k.verifying_key());
        assert_eq!(fp.len(), 32, "fingerprint is first 16 bytes hex = 32 chars");
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn bootstrap_sign_verify_roundtrip() {
        use ed25519_dalek::{Signer, Verifier};
        let dir = tempfile::tempdir().unwrap();
        let k = load_or_init_bootstrap_key(dir.path()).unwrap();
        let msg = b"orca bootstrap envelope";
        let sig = k.sign(msg);
        k.verifying_key().verify(msg, &sig).unwrap();
    }

    #[test]
    fn cert_fingerprint_format() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init(pki).unwrap();
        let bundle = load_server(pki).unwrap();
        let fp = cert_fingerprint(&bundle.cert_pem).unwrap();
        // SHA-256 colon-hex: 32 bytes → 64 hex chars + 31 colons = 95
        assert_eq!(fp.len(), 95);
        assert!(fp.contains(':'));
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit() || c == ':'));
    }

    #[test]
    fn parse_peer_addr_variants() {
        // bare host
        assert_eq!(
            parse_peer_addr("host-g", 12002).unwrap(),
            ("host-g".into(), 12002)
        );
        // host:port
        assert_eq!(
            parse_peer_addr("host-g:9999", 12002).unwrap(),
            ("host-g".into(), 9999)
        );
        // IPv4
        assert_eq!(
            parse_peer_addr("10.0.0.5", 12002).unwrap(),
            ("10.0.0.5".into(), 12002)
        );
        // IPv4:port
        assert_eq!(
            parse_peer_addr("10.0.0.5:443", 12002).unwrap(),
            ("10.0.0.5".into(), 443)
        );
        // bracketed IPv6
        assert_eq!(
            parse_peer_addr("[::1]:8080", 12002).unwrap(),
            ("::1".into(), 8080)
        );
        // bracketed IPv6 without port
        assert_eq!(
            parse_peer_addr("[fe80::1]", 12002).unwrap(),
            ("fe80::1".into(), 12002)
        );
        // bare IPv6 → default port
        assert_eq!(
            parse_peer_addr("fe80::1", 12002).unwrap(),
            ("fe80::1".into(), 12002)
        );
        // whitespace tolerated
        assert_eq!(
            parse_peer_addr("  host-g:1  ", 12002).unwrap(),
            ("host-g".into(), 1)
        );
        // errors
        assert!(parse_peer_addr("", 12002).is_err());
        assert!(parse_peer_addr(":12345", 12002).is_err());
        assert!(parse_peer_addr("host-g:notaport", 12002).is_err());
    }

    #[test]
    fn bootstrap_cert_pubkey_matches_bootstrap_key_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        let signing = load_or_init_bootstrap_key(pki).unwrap();
        let expected_fp = bootstrap_pubkey_fingerprint(&signing.verifying_key());

        let (cert_pem, key_pem) = load_or_init_bootstrap_cert(pki).unwrap();
        assert!(bootstrap_cert_path(pki).exists());

        let chain = certified_key(&cert_pem, &key_pem).unwrap().cert.clone();
        let fp_from_cert = spki_fingerprint_der(&chain[0]).unwrap();
        assert_eq!(
            fp_from_cert, expected_fp,
            "bootstrap cert SPKI fp must equal bootstrap key fp"
        );
    }

    #[test]
    fn bootstrap_cert_reload_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        let (c1, k1) = load_or_init_bootstrap_cert(pki).unwrap();
        let (c2, k2) = load_or_init_bootstrap_cert(pki).unwrap();
        assert_eq!(c1, c2);
        assert_eq!(k1, k2);
    }

    #[test]
    fn signed_envelope_roundtrip() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Body {
            code_hash: String,
            ttl: u32,
        }
        let dir = tempfile::tempdir().unwrap();
        let k = load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = Body {
            code_hash: "abc".into(),
            ttl: 300,
        };
        let env = sign_envelope(&k, &body).unwrap();
        let (decoded, vk): (Body, _) = verify_envelope(&env).unwrap();
        assert_eq!(decoded, body);
        assert_eq!(vk.as_bytes(), k.verifying_key().as_bytes());
    }

    #[test]
    fn signed_envelope_rejects_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let k = load_or_init_bootstrap_key(dir.path()).unwrap();
        let mut env = sign_envelope(&k, &"hello").unwrap();
        env.payload.push('x');
        let r: Result<(String, _)> = verify_envelope(&env);
        assert!(r.is_err());
    }

    #[test]
    fn peer_cert_validity_is_30d_window() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let server_pem = std::fs::read_to_string(mesh_server_cert_path(pki)).unwrap();
        let days = cert_days_remaining(&server_pem).unwrap();
        // Just-issued; allow some slack for clock granularity but it should
        // be near PEER_VALIDITY_DAYS, not anywhere close to 365 or 2*365.
        assert!(
            days <= PEER_VALIDITY_DAYS,
            "got {days}d, expected <= {PEER_VALIDITY_DAYS}"
        );
        assert!(
            days >= PEER_VALIDITY_DAYS - 2,
            "got {days}d, expected >= {}",
            PEER_VALIDITY_DAYS - 2
        );
    }

    #[test]
    fn ca_cert_validity_is_one_year() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let ca_pem = std::fs::read_to_string(mesh_ca_cert_path(pki)).unwrap();
        let days = cert_days_remaining(&ca_pem).unwrap();
        assert!((363..=365).contains(&days), "got {days}d");
    }

    #[test]
    fn should_rotate_fires_inside_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let server_pem = std::fs::read_to_string(mesh_server_cert_path(pki)).unwrap();
        // Just-issued 30d cert; threshold 7d → should NOT rotate.
        assert!(!should_rotate(&server_pem, 7).unwrap());
        // Threshold 60d (bigger than the cert's lifetime) → SHOULD rotate.
        assert!(should_rotate(&server_pem, 60).unwrap());
    }

    #[test]
    fn reissue_swaps_cert_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let before = std::fs::read_to_string(mesh_server_cert_path(pki)).unwrap();
        reissue_mesh_server_cert(pki, "host-g").unwrap();
        let after = std::fs::read_to_string(mesh_server_cert_path(pki)).unwrap();
        assert_ne!(before, after, "reissue must produce a different cert");
        // New cert still validates (chain intact).
        let chain = parse_cert_chain(&after).unwrap();
        assert!(!chain.is_empty());
    }

    #[test]
    fn atomic_write_replaces_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("foo.cert.pem");
        atomic_write_pem(&p, "v1").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "v1");
        atomic_write_pem(&p, "v2").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "v2");
        // tmp file is cleaned up.
        assert!(!p.with_extension("pem.tmp").exists());
    }

    #[test]
    fn ca_rotate_moves_current_to_previous() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let before_cur_cert = std::fs::read_to_string(mesh_ca_cert_path(pki)).unwrap();
        let before_cur_key = std::fs::read_to_string(mesh_ca_key_path(pki)).unwrap();

        rotate_mesh_ca(pki).unwrap();
        assert!(has_mesh_ca_previous(pki));
        let prev_cert = std::fs::read_to_string(mesh_ca_previous_cert_path(pki)).unwrap();
        let prev_key = std::fs::read_to_string(mesh_ca_previous_key_path(pki)).unwrap();
        assert_eq!(prev_cert, before_cur_cert);
        assert_eq!(prev_key, before_cur_key);

        let new_cur = std::fs::read_to_string(mesh_ca_cert_path(pki)).unwrap();
        assert_ne!(new_cur, before_cur_cert, "current CA must be fresh");
    }

    #[test]
    fn drop_previous_is_idempotent_and_clears_slot() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        rotate_mesh_ca(pki).unwrap();
        assert!(has_mesh_ca_previous(pki));
        drop_mesh_ca_previous(pki).unwrap();
        assert!(!has_mesh_ca_previous(pki));
        // Second call: no-op, no error.
        drop_mesh_ca_previous(pki).unwrap();
    }

    #[test]
    fn root_store_spans_two_cas() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init_mesh_ca(pki, "host-g").unwrap();
        let old_ca = std::fs::read_to_string(mesh_ca_cert_path(pki)).unwrap();
        rotate_mesh_ca(pki).unwrap();
        let new_ca = std::fs::read_to_string(mesh_ca_cert_path(pki)).unwrap();
        let store = ca_root_store_multi([new_ca.as_str(), old_ca.as_str()]).unwrap();
        assert_eq!(store.len(), 2, "trust store should hold both CAs");
    }

    #[test]
    fn import_state_round_trips_both_slots() {
        let src_dir = tempfile::tempdir().unwrap();
        init_mesh_ca(src_dir.path(), "host-g").unwrap();
        rotate_mesh_ca(src_dir.path()).unwrap();
        let cur_c = std::fs::read_to_string(mesh_ca_cert_path(src_dir.path())).unwrap();
        let cur_k = std::fs::read_to_string(mesh_ca_key_path(src_dir.path())).unwrap();
        let prv_c = std::fs::read_to_string(mesh_ca_previous_cert_path(src_dir.path())).unwrap();
        let prv_k = std::fs::read_to_string(mesh_ca_previous_key_path(src_dir.path())).unwrap();

        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        import_mesh_ca_state(dst.path(), &cur_c, &cur_k, Some(&prv_c), Some(&prv_k)).unwrap();
        assert!(has_mesh_ca_key(dst.path()));
        assert!(has_mesh_ca_previous(dst.path()));
    }

    #[test]
    fn capability_round_trip_and_display() {
        assert_eq!(Capability::General.as_str(), "general");
        assert_eq!(Capability::Sensitive.as_str(), "sensitive");
        assert_eq!(format!("{}", Capability::General), "general");
        assert_eq!(format!("{}", Capability::Sensitive), "sensitive");
        assert!(matches!(
            "general".parse::<Capability>().unwrap(),
            Capability::General
        ));
        assert!(matches!(
            "sensitive".parse::<Capability>().unwrap(),
            Capability::Sensitive
        ));
        assert!("bogus".parse::<Capability>().is_err());
    }

    #[test]
    fn load_mesh_bundles_errors_when_uninitialized() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_mesh_server(dir.path()).is_err());
        assert!(load_mesh_client(dir.path()).is_err());
        assert!(!has_mesh_ca_key(dir.path()));
    }

    #[test]
    fn load_mesh_bundles_succeed_after_init() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "host-load").unwrap();
        let s = load_mesh_server(dir.path()).unwrap();
        assert!(s.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(s.key_pem.contains("BEGIN"));
        let c = load_mesh_client(dir.path()).unwrap();
        assert!(c.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(has_mesh_ca_key(dir.path()));
    }

    #[test]
    fn build_peer_csr_both_roles_and_sign_full_flow() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr_c, key_c) = build_peer_csr("joiner", PeerRole::Client).unwrap();
        assert!(csr_c.contains("CERTIFICATE REQUEST"));
        assert!(key_c.contains("BEGIN"));
        let (csr_s, _) = build_peer_csr("joiner", PeerRole::Server).unwrap();
        assert!(csr_s.contains("CERTIFICATE REQUEST"));

        let (cert_c, ca_c) = sign_peer_csr(dir.path(), &csr_c, "joiner", PeerRole::Client).unwrap();
        assert!(cert_c.contains("BEGIN CERTIFICATE"));
        assert!(ca_c.contains("BEGIN CERTIFICATE"));
        let (cert_s, _) = sign_peer_csr(dir.path(), &csr_s, "joiner", PeerRole::Server).unwrap();
        assert!(cert_s.contains("BEGIN CERTIFICATE"));

        // Verify CN was rewritten per role regardless of CSR contents.
        let summary_c = cert_summary(&cert_c).unwrap();
        assert_eq!(summary_c.cn, "joiner");
        let summary_s = cert_summary(&cert_s).unwrap();
        assert_eq!(summary_s.cn, "orca-mesh-server");
    }

    #[test]
    fn sign_peer_csr_rejects_without_ca_key() {
        let dir = tempfile::tempdir().unwrap();
        let (csr, _) = build_peer_csr("x", PeerRole::Client).unwrap();
        let err = sign_peer_csr(dir.path(), &csr, "x", PeerRole::Client)
            .err()
            .unwrap();
        assert!(format!("{err}").contains("mesh CA private key"));
    }

    #[test]
    fn export_and_import_mesh_ca_keypair_round_trip() {
        let src = tempfile::tempdir().unwrap();
        init_mesh_ca(src.path(), "founder").unwrap();
        let (cert_pem, key_pem) = export_mesh_ca_keypair(src.path()).unwrap();

        // Set up a destination that already has the SAME CA cert (typical
        // post-join state) but no key.
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        std::fs::write(mesh_ca_cert_path(dst.path()), &cert_pem).unwrap();
        assert!(!has_mesh_ca_key(dst.path()));
        import_mesh_ca_keypair(dst.path(), &cert_pem, &key_pem).unwrap();
        assert!(has_mesh_ca_key(dst.path()));
    }

    #[test]
    fn import_mesh_ca_keypair_refuses_when_a_key_already_exists() {
        let src = tempfile::tempdir().unwrap();
        init_mesh_ca(src.path(), "founder").unwrap();
        let (cert_pem, key_pem) = export_mesh_ca_keypair(src.path()).unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        std::fs::write(mesh_ca_cert_path(dst.path()), &cert_pem).unwrap();
        import_mesh_ca_keypair(dst.path(), &cert_pem, &key_pem).unwrap();
        let err = import_mesh_ca_keypair(dst.path(), &cert_pem, &key_pem).unwrap_err();
        assert!(format!("{err:#}").contains("already holds"), "got: {err:#}");
    }

    #[test]
    fn rotation_and_state_import_record_retired_cas() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (first, _) = export_mesh_ca_keypair(dir.path()).unwrap();
        rotate_mesh_ca(dir.path()).unwrap();
        let (second, second_key) = export_mesh_ca_keypair(dir.path()).unwrap();
        assert_eq!(
            retired_mesh_ca_fingerprints(dir.path()).unwrap(),
            vec![cert_fingerprint(&first).unwrap()]
        );

        let other = tempfile::tempdir().unwrap();
        init_mesh_ca(other.path(), "founder").unwrap();
        let (third, third_key) = export_mesh_ca_keypair(other.path()).unwrap();
        import_mesh_ca_state(
            dir.path(),
            &third,
            &third_key,
            Some(&second),
            Some(&second_key),
        )
        .unwrap();
        assert_eq!(
            retired_mesh_ca_fingerprints(dir.path()).unwrap(),
            vec![
                cert_fingerprint(&first).unwrap(),
                cert_fingerprint(&second).unwrap()
            ]
        );
    }

    #[test]
    fn import_mesh_ca_rejects_mismatched_cert() {
        let src = tempfile::tempdir().unwrap();
        init_mesh_ca(src.path(), "founder").unwrap();
        let (_, real_key) = export_mesh_ca_keypair(src.path()).unwrap();

        let other = tempfile::tempdir().unwrap();
        init_mesh_ca(other.path(), "founder").unwrap();
        let (other_cert, _) = export_mesh_ca_keypair(other.path()).unwrap();

        // dst has src's cert but we hand it other's cert during import
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        let (src_cert, _) = export_mesh_ca_keypair(src.path()).unwrap();
        std::fs::write(mesh_ca_cert_path(dst.path()), &src_cert).unwrap();

        let err = import_mesh_ca_keypair(dst.path(), &other_cert, &real_key)
            .err()
            .unwrap();
        assert!(format!("{err}").contains("does not match"));
    }

    #[test]
    fn import_mesh_ca_rejects_a_key_that_is_not_the_cert_key() {
        let src = tempfile::tempdir().unwrap();
        init_mesh_ca(src.path(), "founder").unwrap();
        let (cert_pem, _) = export_mesh_ca_keypair(src.path()).unwrap();
        let other = tempfile::tempdir().unwrap();
        init_mesh_ca(other.path(), "founder").unwrap();
        let (_, other_key) = export_mesh_ca_keypair(other.path()).unwrap();

        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        std::fs::write(mesh_ca_cert_path(dst.path()), &cert_pem).unwrap();
        let err = import_mesh_ca_keypair(dst.path(), &cert_pem, &other_key).unwrap_err();
        assert!(
            format!("{err:#}").contains("does not match"),
            "got: {err:#}"
        );
        assert!(!has_mesh_ca_key(dst.path()));
        assert!(
            import_mesh_ca_state(dst.path(), &cert_pem, &other_key, None, None).is_err(),
            "state import must refuse a mismatched pair"
        );
    }

    #[test]
    fn export_mesh_ca_keypair_errors_when_no_key() {
        let dir = tempfile::tempdir().unwrap();
        assert!(export_mesh_ca_keypair(dir.path()).is_err());
    }

    #[test]
    fn reissue_mesh_client_cert_swaps_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "host-cli").unwrap();
        let before = std::fs::read_to_string(mesh_client_cert_path(dir.path())).unwrap();
        reissue_mesh_client_cert(dir.path(), "host-cli").unwrap();
        let after = std::fs::read_to_string(mesh_client_cert_path(dir.path())).unwrap();
        assert_ne!(before, after);
        assert_eq!(cert_summary(&after).unwrap().cn, "host-cli");
    }

    #[test]
    fn reissue_client_errors_without_ca_key() {
        let dir = tempfile::tempdir().unwrap();
        assert!(reissue_mesh_client_cert(dir.path(), "x").is_err());
    }

    fn pems<'a>(
        client_cert: &'a str,
        client_key: &'a str,
        server_cert: &'a str,
        server_key: &'a str,
    ) -> RefreshedPeerCerts<'a> {
        RefreshedPeerCerts {
            client: PeerPems {
                cert: client_cert,
                key: client_key,
            },
            server: PeerPems {
                cert: server_cert,
                key: server_key,
            },
        }
    }

    #[test]
    fn build_refresh_csrs_then_install_refreshed_peer_certs() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "host-r").unwrap();
        let RefreshCsrPems {
            client_csr: csr_c,
            client_key: key_c,
            server_csr: csr_s,
            server_key: key_s,
        } = build_refresh_csrs("host-r").unwrap();
        let (cert_c, _) = sign_peer_csr(dir.path(), &csr_c, "host-r", PeerRole::Client).unwrap();
        let (cert_s, _) = sign_peer_csr(dir.path(), &csr_s, "host-r", PeerRole::Server).unwrap();
        install_refreshed_peer_certs(
            dir.path(),
            "host-r",
            &pems(&cert_c, &key_c, &cert_s, &key_s),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(mesh_client_cert_path(dir.path())).unwrap(),
            cert_c
        );
        assert_eq!(
            std::fs::read_to_string(mesh_server_cert_path(dir.path())).unwrap(),
            cert_s
        );
    }

    struct RefreshFixture {
        dir: tempfile::TempDir,
        key_c: Zeroizing<String>,
        key_s: Zeroizing<String>,
        cert_c: String,
        cert_s: String,
    }

    fn refresh_fixture(host: &str) -> RefreshFixture {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), host).unwrap();
        let RefreshCsrPems {
            client_csr: csr_c,
            client_key: key_c,
            server_csr: csr_s,
            server_key: key_s,
        } = build_refresh_csrs(host).unwrap();
        let (cert_c, _) = sign_peer_csr(dir.path(), &csr_c, host, PeerRole::Client).unwrap();
        let (cert_s, _) = sign_peer_csr(dir.path(), &csr_s, host, PeerRole::Server).unwrap();
        RefreshFixture {
            dir,
            key_c,
            key_s,
            cert_c,
            cert_s,
        }
    }

    fn assert_install_refused(f: &RefreshFixture, cert_c: &str, cert_s: &str, needle: &str) {
        let before = std::fs::read_to_string(mesh_client_cert_path(f.dir.path())).unwrap();
        let err = install_refreshed_peer_certs(
            f.dir.path(),
            "host-r",
            &pems(cert_c, &f.key_c, cert_s, &f.key_s),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains(needle), "got: {err:#}");
        assert_eq!(
            std::fs::read_to_string(mesh_client_cert_path(f.dir.path())).unwrap(),
            before,
            "a refused refresh must not touch the installed certs"
        );
    }

    #[test]
    fn install_refreshed_refuses_leaf_for_another_host() {
        let f = refresh_fixture("host-r");
        let (csr, _) = build_peer_csr("host-r", PeerRole::Client).unwrap();
        // Signed under our CA and with valid SANs for its CN — just not ours.
        let (other, _) = sign_peer_csr(f.dir.path(), &csr, "host-x", PeerRole::Client).unwrap();
        assert_install_refused(&f, &other, &f.cert_s, "client cert");
    }

    #[test]
    fn install_refreshed_refuses_leaf_without_our_csr_key() {
        let f = refresh_fixture("host-r");
        let (csr, _) = build_peer_csr("host-r", PeerRole::Server).unwrap();
        let (other_key_cert, _) =
            sign_peer_csr(f.dir.path(), &csr, "host-r", PeerRole::Server).unwrap();
        assert_install_refused(&f, &f.cert_c, &other_key_cert, "key from our CSR");
    }

    #[test]
    fn install_refreshed_refuses_leaf_from_foreign_ca() {
        let f = refresh_fixture("host-r");
        let rogue = tempfile::tempdir().unwrap();
        init_mesh_ca(rogue.path(), "rogue").unwrap();
        let csr_c = build_refresh_csrs("host-r").unwrap().client_csr;
        let (rogue_c, _) = sign_peer_csr(rogue.path(), &csr_c, "host-r", PeerRole::Client).unwrap();
        assert_install_refused(
            &f,
            &rogue_c,
            &f.cert_s,
            "does not verify against the mesh CA",
        );
    }

    #[test]
    fn install_refreshed_refuses_swapped_roles() {
        let f = refresh_fixture("host-r");
        assert_install_refused(&f, &f.cert_s, &f.cert_c, "does not verify");
    }

    #[test]
    fn install_refreshed_refuses_leaf_with_extra_san() {
        let f = refresh_fixture("host-r");
        let ca_cert = std::fs::read_to_string(mesh_ca_cert_path(f.dir.path())).unwrap();
        let ca_key =
            KeyPair::from_pem(&std::fs::read_to_string(mesh_ca_key_path(f.dir.path())).unwrap())
                .unwrap();
        let issuer = ca_issuer(&ca_cert, ca_key).unwrap();
        let key = KeyPair::from_pem(&f.key_c).unwrap();
        let mut sans = mesh_client_sans("host-r");
        sans.push("evil.example".to_owned());
        let mut params = CertificateParams::new(sans).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "host-r");
        params.distinguished_name = dn;
        let cert = signed_by(&mut params, &key, &issuer).unwrap().pem();
        assert_install_refused(&f, &cert, &f.cert_s, "SANs");
    }

    fn server_cert_without_identity(f: &RefreshFixture) -> String {
        let key = KeyPair::from_pem(&f.key_s).unwrap();
        let csr = CertificateParams::new(mesh_shared_server_sans())
            .unwrap()
            .serialize_request(&key)
            .unwrap()
            .pem()
            .unwrap();
        sign_peer_csr(f.dir.path(), &csr, "host-r", PeerRole::Server)
            .unwrap()
            .0
    }

    #[test]
    fn install_refreshed_refuses_identity_downgrade() {
        let f = refresh_fixture("host-r");
        let bare = server_cert_without_identity(&f);
        assert_install_refused(&f, &f.cert_c, &bare, "--action unpin --id");
    }

    #[test]
    fn install_refreshed_refuses_identity_downgrade_when_current_unreadable() {
        let f = refresh_fixture("host-r");
        let bare = server_cert_without_identity(&f);
        std::fs::write(mesh_server_cert_path(f.dir.path()), "not a cert").unwrap();
        assert_install_refused(&f, &f.cert_c, &bare, "unreadable");
    }

    #[test]
    fn install_refreshed_accepts_no_identity_when_current_has_none() {
        let f = refresh_fixture("host-r");
        let bare = server_cert_without_identity(&f);
        std::fs::write(mesh_server_cert_path(f.dir.path()), &bare).unwrap();
        install_refreshed_peer_certs(
            f.dir.path(),
            "host-r",
            &pems(&f.cert_c, &f.key_c, &bare, &f.key_s),
        )
        .unwrap();
    }

    #[test]
    fn install_refreshed_accepts_leaves_under_previous_ca() {
        let f = refresh_fixture("host-r");
        rotate_mesh_ca(f.dir.path()).unwrap();
        install_refreshed_peer_certs(
            f.dir.path(),
            "host-r",
            &pems(&f.cert_c, &f.key_c, &f.cert_s, &f.key_s),
        )
        .unwrap();
    }

    #[test]
    fn peer_common_name_extracts_cn_from_signed_cert() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr, _) = build_peer_csr("alice", PeerRole::Client).unwrap();
        let (cert_pem, _) = sign_peer_csr(dir.path(), &csr, "alice", PeerRole::Client).unwrap();
        let chain = parse_cert_chain(&cert_pem).unwrap();
        assert_eq!(peer_common_name(&chain[0]).unwrap(), "alice");
    }

    fn sorted_dns_names(cert_pem: &str) -> Vec<String> {
        let mut names = cert_dns_names(cert_pem).expect("parse cert SANs");
        names.sort();
        names
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn sign_peer_csr_server_sans_match_mesh_server_sans() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr, _) = build_peer_csr("joiner", PeerRole::Server).unwrap();
        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Server).unwrap();
        assert_eq!(sorted_dns_names(&cert), sorted(mesh_server_sans("joiner")));
        let der = first_cert_der(&cert).unwrap();
        assert_eq!(
            mesh_server_identity(&der).unwrap().as_deref(),
            Some("joiner")
        );
    }

    #[test]
    fn sign_peer_csr_server_without_identity_request_gets_none() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let key = gen_keypair().unwrap();
        let params = CertificateParams::new(mesh_shared_server_sans()).unwrap();
        let csr = params.serialize_request(&key).unwrap().pem().unwrap();
        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Server).unwrap();
        assert_eq!(sorted_dns_names(&cert), sorted(mesh_shared_server_sans()));
        assert_eq!(
            mesh_server_identity(&first_cert_der(&cert).unwrap()).unwrap(),
            None
        );
    }

    #[test]
    fn mesh_server_identity_refuses_two_identity_names() {
        let key = gen_keypair().unwrap();
        let mut params = CertificateParams::new(vec![
            mesh_identity_san("system-x"),
            mesh_identity_san("system-y"),
        ])
        .unwrap();
        let cert = self_signed(&mut params, &key).unwrap();
        assert!(mesh_server_identity(cert.der()).is_err());
    }

    #[test]
    fn sign_peer_csr_server_identity_is_always_the_signed_cn() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr, _) = build_peer_csr("someone-else", PeerRole::Server).unwrap();
        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Server).unwrap();
        assert_eq!(
            mesh_server_identity(&first_cert_der(&cert).unwrap()).unwrap(),
            None
        );
    }

    #[test]
    fn sign_peer_csr_client_sans_match_mesh_client_sans() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr, _) = build_peer_csr("joiner", PeerRole::Client).unwrap();
        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client).unwrap();
        assert_eq!(sorted_dns_names(&cert), sorted(mesh_client_sans("joiner")));
    }

    #[test]
    fn csr_signed_and_self_signed_server_leaves_have_identical_sans() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let self_signed = std::fs::read_to_string(mesh_server_cert_path(dir.path())).unwrap();
        let (csr, _) = build_peer_csr("founder", PeerRole::Server).unwrap();
        let (csr_signed, _) = sign_peer_csr(dir.path(), &csr, "founder", PeerRole::Server).unwrap();
        assert_eq!(
            sorted_dns_names(&csr_signed),
            sorted_dns_names(&self_signed)
        );
    }

    #[test]
    fn sign_peer_csr_overrides_joiner_requested_sans() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let key = gen_keypair().unwrap();
        let mut params = CertificateParams::new(vec![
            "evil.example".to_owned(),
            "someone-else.mesh.orca.local".to_owned(),
        ])
        .unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "someone-else");
        params.distinguished_name = dn;
        let csr = params.serialize_request(&key).unwrap().pem().unwrap();

        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client).unwrap();
        assert_eq!(sorted_dns_names(&cert), sorted(mesh_client_sans("joiner")));
        assert_eq!(cert_summary(&cert).unwrap().cn, "joiner");
    }

    #[test]
    fn sign_peer_csr_rejects_a_tampered_signature() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        let key = gen_keypair()?;
        let params = CertificateParams::new(mesh_client_sans("joiner"))?;
        let mut der = params.serialize_request(&key)?.der().to_vec();
        let last = der.last_mut().context("empty CSR")?;
        *last ^= 0x01;
        let csr = pem::encode(&pem::Pem::new("CERTIFICATE REQUEST", der));
        let err = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)
            .err()
            .context("tampered CSR was signed")?;
        assert!(format!("{err:#}").contains("CSR signature does not verify"));
        Ok(())
    }

    #[test]
    fn sign_peer_csr_accepts_an_ecdsa_p256_csr() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        let key = KeyPair::generate_p256()?;
        let csr = CertificateParams::new(mesh_client_sans("joiner"))?
            .serialize_request(&key)?
            .pem()?;
        let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
        assert_eq!(cert_summary(&cert)?.cn, "joiner");
        Ok(())
    }

    mod forged {
        use super::*;
        use x509_cert::attr::Attribute;
        use x509_cert::der::asn1::{Any, BitString, ObjectIdentifier, SetOfVec, Utf8StringRef};
        use x509_cert::der::oid::db::{rfc2985, rfc5912, rfc8410};
        use x509_cert::request::{CertReq, CertReqInfo, Version};
        use x509_cert::spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};

        struct ForgedCsr<'a> {
            key_alg: ObjectIdentifier,
            key_params: Option<Any>,
            public_key: &'a [u8],
            sig_alg: ObjectIdentifier,
            attributes: Vec<Attribute>,
        }

        fn forge(spec: ForgedCsr<'_>, sign: impl FnOnce(&[u8]) -> Vec<u8>) -> Result<String> {
            let info = CertReqInfo {
                version: Version::V1,
                subject: Name::default(),
                public_key: SubjectPublicKeyInfoOwned {
                    algorithm: AlgorithmIdentifierOwned {
                        oid: spec.key_alg,
                        parameters: spec.key_params,
                    },
                    subject_public_key: BitString::new(0, spec.public_key)?,
                },
                attributes: SetOfVec::try_from(spec.attributes)?,
            };
            let signature = sign(&info.to_der()?);
            let csr = CertReq {
                info,
                algorithm: AlgorithmIdentifierOwned {
                    oid: spec.sig_alg,
                    parameters: None,
                },
                signature: BitString::new(0, signature)?,
            };
            Ok(pem::encode(&pem::Pem::new(
                "CERTIFICATE REQUEST",
                csr.to_der()?,
            )))
        }

        fn curve(oid: ObjectIdentifier) -> Result<Option<Any>> {
            Ok(Some(Any::encode_from(&oid)?))
        }

        fn sign_with(key: &KeyPair) -> impl FnOnce(&[u8]) -> Vec<u8> + '_ {
            |msg| SigningKey::sign(key, msg).unwrap()
        }

        fn refusal(csr: &str) -> Result<String> {
            let dir = tempfile::tempdir()?;
            init_mesh_ca(dir.path(), "founder")?;
            let err = sign_peer_csr(dir.path(), csr, "joiner", PeerRole::Client)
                .err()
                .context("forged CSR was signed")?;
            Ok(format!("{err:#}"))
        }

        fn p256_csr(
            key: &KeyPair,
            key_params: Option<Any>,
            attributes: Vec<Attribute>,
        ) -> Result<String> {
            forge(
                ForgedCsr {
                    key_alg: rfc5912::ID_EC_PUBLIC_KEY,
                    key_params,
                    public_key: key.der_bytes(),
                    sig_alg: rfc5912::ECDSA_WITH_SHA_256,
                    attributes,
                },
                sign_with(key),
            )
        }

        #[test]
        fn a_well_formed_forged_csr_is_signed() -> Result<()> {
            let dir = tempfile::tempdir()?;
            init_mesh_ca(dir.path(), "founder")?;
            let key = KeyPair::generate_p256()?;
            let csr = p256_csr(&key, curve(rfc5912::SECP_256_R_1)?, Vec::new())?;
            let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
            assert_eq!(cert_summary(&cert)?.cn, "joiner");
            Ok(())
        }

        #[test]
        fn an_rsa_csr_is_refused() -> Result<()> {
            use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
            use aws_lc_rs::signature::RSA_PKCS1_SHA256;

            let key = RsaKeyPair::generate(KeySize::Rsa2048)
                .map_err(|_| anyhow::anyhow!("generate RSA key"))?;
            let csr = forge(
                ForgedCsr {
                    key_alg: rfc5912::RSA_ENCRYPTION,
                    key_params: Some(Any::null()),
                    public_key: aws_lc_rs::signature::KeyPair::public_key(&key).as_ref(),
                    sig_alg: rfc5912::SHA_256_WITH_RSA_ENCRYPTION,
                    attributes: Vec::new(),
                },
                |msg| {
                    let mut sig = vec![0; key.public_modulus_len()];
                    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), msg, &mut sig)
                        .unwrap();
                    sig
                },
            )?;
            assert!(refusal(&csr)?.contains("unsupported CSR signature algorithm"));
            Ok(())
        }

        #[test]
        fn a_p521_csr_is_refused() -> Result<()> {
            use aws_lc_rs::signature::ECDSA_P521_SHA512_ASN1_SIGNING;

            let rng = SystemRandom::new();
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_ASN1_SIGNING, &rng)
                .map_err(|_| anyhow::anyhow!("generate P-521 key"))?;
            let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P521_SHA512_ASN1_SIGNING, pkcs8.as_ref())
                .map_err(|_| anyhow::anyhow!("load P-521 key"))?;
            let csr = forge(
                ForgedCsr {
                    key_alg: rfc5912::ID_EC_PUBLIC_KEY,
                    key_params: curve(rfc5912::SECP_521_R_1)?,
                    public_key: key.public_key().as_ref(),
                    sig_alg: rfc5912::ECDSA_WITH_SHA_512,
                    attributes: Vec::new(),
                },
                |msg| key.sign(&rng, msg).unwrap().as_ref().to_vec(),
            )?;
            assert!(refusal(&csr)?.contains("unsupported CSR signature algorithm"));
            Ok(())
        }

        #[test]
        fn an_ed448_csr_is_refused() -> Result<()> {
            let csr = forge(
                ForgedCsr {
                    key_alg: rfc8410::ID_ED_448,
                    key_params: None,
                    public_key: &[7; 57],
                    sig_alg: rfc8410::ID_ED_448,
                    attributes: Vec::new(),
                },
                |_| vec![7; 114],
            )?;
            assert!(refusal(&csr)?.contains("unsupported CSR signature algorithm"));
            Ok(())
        }

        #[test]
        fn a_p256_signature_over_a_key_labelled_p384_is_refused() -> Result<()> {
            let key = KeyPair::generate_p256()?;
            let csr = p256_csr(&key, curve(rfc5912::SECP_384_R_1)?, Vec::new())?;
            assert!(refusal(&csr)?.contains("does not match its signature algorithm"));
            Ok(())
        }

        #[test]
        fn an_ed25519_signature_over_an_ec_key_is_refused() -> Result<()> {
            let key = KeyPair::generate_ed25519()?;
            let csr = forge(
                ForgedCsr {
                    key_alg: rfc5912::ID_EC_PUBLIC_KEY,
                    key_params: curve(rfc5912::SECP_256_R_1)?,
                    public_key: key.der_bytes(),
                    sig_alg: rfc8410::ID_ED_25519,
                    attributes: Vec::new(),
                },
                sign_with(&key),
            )?;
            assert!(refusal(&csr)?.contains("does not match its signature algorithm"));
            Ok(())
        }

        #[test]
        fn an_ed25519_key_with_parameters_is_refused() -> Result<()> {
            let key = KeyPair::generate_ed25519()?;
            let csr = forge(
                ForgedCsr {
                    key_alg: rfc8410::ID_ED_25519,
                    key_params: Some(Any::null()),
                    public_key: key.der_bytes(),
                    sig_alg: rfc8410::ID_ED_25519,
                    attributes: Vec::new(),
                },
                sign_with(&key),
            )?;
            assert!(refusal(&csr)?.contains("does not match its signature algorithm"));
            Ok(())
        }

        fn san_extensions(name: &str) -> Result<Any> {
            use x509_cert::der::asn1::{Ia5String, OctetString};
            use x509_cert::ext::Extension;
            let san = SubjectAltName(vec![GeneralName::DnsName(Ia5String::new(name)?)]);
            Ok(Any::encode_from(&vec![Extension {
                extn_id: rfc5912::ID_CE_SUBJECT_ALT_NAME,
                critical: false,
                extn_value: OctetString::new(san.to_der()?)?,
            }])?)
        }

        fn swap_once(bytes: &[u8], from: &[u8], to: &[u8]) -> Result<Vec<u8>> {
            let at = bytes
                .windows(from.len())
                .position(|w| w == from)
                .context("pattern not found")?;
            let mut out = bytes.to_vec();
            out.get_mut(at..at + from.len())
                .context("pattern out of range")?
                .copy_from_slice(to);
            Ok(out)
        }

        #[test]
        fn an_unsorted_extension_request_set_signed_as_sent_is_accepted() -> Result<()> {
            let dir = tempfile::tempdir()?;
            init_mesh_ca(dir.path(), "founder")?;
            let key = KeyPair::generate_p256()?;
            let (low, high) = {
                let a = san_extensions("a.test")?.to_der()?;
                let b = san_extensions("b.test")?.to_der()?;
                if a < b { (a, b) } else { (b, a) }
            };
            let info = CertReqInfo {
                version: Version::V1,
                subject: Name::default(),
                public_key: SubjectPublicKeyInfoOwned {
                    algorithm: AlgorithmIdentifierOwned {
                        oid: rfc5912::ID_EC_PUBLIC_KEY,
                        parameters: curve(rfc5912::SECP_256_R_1)?,
                    },
                    subject_public_key: BitString::new(0, key.der_bytes())?,
                },
                attributes: SetOfVec::try_from(vec![Attribute {
                    oid: rfc2985::PKCS_9_AT_EXTENSION_REQUEST,
                    values: SetOfVec::try_from(vec![Any::from_der(&low)?, Any::from_der(&high)?])?,
                }])?,
            };
            let sorted_info = info.to_der()?;
            let sorted_values = [low.as_slice(), high.as_slice()].concat();
            let unsorted_values = [high.as_slice(), low.as_slice()].concat();
            let unsorted_info = swap_once(&sorted_info, &sorted_values, &unsorted_values)?;
            assert_ne!(unsorted_info, sorted_info);
            let signature = SigningKey::sign(&key, &unsorted_info)?;
            let sorted_csr = CertReq {
                info,
                algorithm: AlgorithmIdentifierOwned {
                    oid: rfc5912::ECDSA_WITH_SHA_256,
                    parameters: None,
                },
                signature: BitString::new(0, signature)?,
            }
            .to_der()?;
            let csr = pem::encode(&pem::Pem::new(
                "CERTIFICATE REQUEST",
                swap_once(&sorted_csr, &sorted_info, &unsorted_info)?,
            ));
            let (cert, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
            assert_eq!(cert_summary(&cert)?.cn, "joiner");
            Ok(())
        }

        #[test]
        fn an_unknown_csr_attribute_is_refused() -> Result<()> {
            let key = KeyPair::generate_p256()?;
            let password = Attribute {
                oid: rfc2985::PKCS_9_AT_CHALLENGE_PASSWORD,
                values: SetOfVec::try_from(vec![Any::encode_from(&Utf8StringRef::new(
                    "hunter2",
                )?)?])?,
            };
            let csr = p256_csr(&key, curve(rfc5912::SECP_256_R_1)?, vec![password])?;
            assert!(refusal(&csr)?.contains("unsupported attribute"));
            Ok(())
        }
    }

    #[test]
    fn a_ca_request_is_issued_as_a_leaf() -> Result<()> {
        use x509_cert::ext::pkix::BasicConstraints as Bc;

        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        let key = gen_keypair()?;
        let mut params = CertificateParams::new(mesh_client_sans("joiner"))?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let csr = params.serialize_request(&key)?.pem()?;
        let (cert_pem, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
        let cert = parse_cert(first_cert_der(&cert_pem)?.as_ref())?;
        let tbs = cert.tbs_certificate();
        assert!(
            !tbs.get_extension::<Bc>()?
                .is_some_and(|(_, constraints)| constraints.ca)
        );
        assert!(
            !tbs.get_extension::<KeyUsage>()?
                .is_some_and(|(_, ku)| ku.key_cert_sign() || ku.crl_sign())
        );
        assert!(
            ensure_valid_ca_cert(&cert_pem, time::OffsetDateTime::now_utc().unix_timestamp())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn issued_issuer_dn_is_byte_identical_to_the_ca_subject() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        init(dir.path())?;
        refresh_rest_server_cert(dir.path())?;
        let (csr, _) = build_peer_csr("joiner", PeerRole::Client)?;
        let (peer_pem, mesh_ca_pem) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
        let rest_pem = read_pki_file(server_cert_path(dir.path()))?;
        let rest_ca_pem = read_pki_file(ca_cert_path(dir.path()))?;
        for (leaf, ca) in [(peer_pem, mesh_ca_pem), (rest_pem, rest_ca_pem)] {
            let leaf = parse_cert(first_cert_der(&leaf)?.as_ref())?;
            let ca = parse_cert(first_cert_der(&ca)?.as_ref())?;
            assert_eq!(
                leaf.tbs_certificate().issuer().to_der()?,
                ca.tbs_certificate().subject().to_der()?
            );
        }
        Ok(())
    }

    #[test]
    fn ca_issuer_refuses_a_key_that_is_not_the_ca_key() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        let ca_cert = read_pki_file(mesh_ca_cert_path(dir.path()))?;
        let err = ca_issuer(&ca_cert, gen_keypair()?)
            .err()
            .context("a foreign key became the CA issuer")?;
        assert!(format!("{err:#}").contains("CA key does not match"));
        Ok(())
    }

    #[test]
    fn serials_are_random_positive_and_at_most_20_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_mesh_ca(dir.path(), "founder")?;
        let (csr, _) = build_peer_csr("joiner", PeerRole::Client)?;
        let serials = (0..2)
            .map(|_| {
                let (pem, _) = sign_peer_csr(dir.path(), &csr, "joiner", PeerRole::Client)?;
                let cert = parse_cert(first_cert_der(&pem)?.as_ref())?;
                Ok(cert.tbs_certificate().serial_number().as_bytes().to_vec())
            })
            .collect::<Result<Vec<_>>>()?;
        assert_ne!(
            serials[0], serials[1],
            "re-issuing one key repeated a serial"
        );
        for serial in &serials {
            assert!(serial.len() <= 20);
            assert!(serial[0] & 0x80 == 0, "serial must be positive");
        }
        Ok(())
    }

    #[test]
    fn verify_refreshed_refuses_an_expired_leaf() -> Result<()> {
        let f = refresh_fixture("host-r");
        let ca_cert = read_pki_file(mesh_ca_cert_path(f.dir.path()))?;
        let ca_key = KeyPair::from_pem(&read_pki_file(mesh_ca_key_path(f.dir.path()))?)?;
        let issuer = ca_issuer(&ca_cert, ca_key)?;
        let key = KeyPair::from_pem(&f.key_c)?;
        let mut params = CertificateParams::new(mesh_client_sans("host-r"))?;
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "host-r");
        dn.push(DnType::OrganizationName, "orca");
        dn.push(DnType::OrganizationalUnitName, "mesh-client");
        params.distinguished_name = dn;
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(10);
        params.not_after = now - time::Duration::days(1);
        let expired = signed_by(&mut params, &key, &issuer)?.pem();
        let err = verify_refreshed_peer_certs(
            f.dir.path(),
            "host-r",
            &pems(&expired, &f.key_c, &f.cert_s, &f.key_s),
        )
        .err()
        .context("an expired leaf verified")?;
        assert!(
            format!("{err:#}").contains("does not verify"),
            "got: {err:#}"
        );
        Ok(())
    }

    #[test]
    fn verify_refreshed_refuses_a_leaf_from_another_issuer() -> Result<()> {
        let f = refresh_fixture("host-r");
        let rogue = tempfile::tempdir()?;
        init_mesh_ca(rogue.path(), "rogue")?;
        let key = KeyPair::from_pem(&f.key_s)?;
        let csr = CertificateParams::new(mesh_server_sans("host-r"))?
            .serialize_request(&key)?
            .pem()?;
        let (rogue_s, _) = sign_peer_csr(rogue.path(), &csr, "host-r", PeerRole::Server)?;
        let err = verify_refreshed_peer_certs(
            f.dir.path(),
            "host-r",
            &pems(&f.cert_c, &f.key_c, &rogue_s, &f.key_s),
        )
        .err()
        .context("a foreign-issuer leaf verified")?;
        assert!(
            format!("{err:#}").contains("server cert does not verify against the mesh CA"),
            "got: {err:#}"
        );
        Ok(())
    }

    #[test]
    fn peer_common_name_errors_on_garbage() {
        assert!(peer_common_name(&[0u8; 4]).is_err());
    }

    #[test]
    fn cert_summary_returns_populated_fields() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "host-cs").unwrap();
        let pem = std::fs::read_to_string(mesh_server_cert_path(dir.path())).unwrap();
        let s = cert_summary(&pem).unwrap();
        assert_eq!(s.cn, "orca-mesh-server");
        assert!(!s.fingerprint.is_empty());
        assert!(s.expires_at > s.issued_at);
        assert!(s.days_remaining > 0);
    }

    #[test]
    fn cert_summary_errors_on_empty_pem() {
        assert!(cert_summary("").is_err());
    }

    #[test]
    fn rest_server_cert_localhost_san_and_browser_compat_true() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let pem = std::fs::read_to_string(server_cert_path(dir.path())).unwrap();
        assert!(rest_server_cert_has_localhost_san(&pem));
        assert!(rest_server_cert_is_browser_compatible(&pem));
    }

    #[test]
    fn rest_server_cert_predicates_false_on_garbage() {
        assert!(!rest_server_cert_has_localhost_san("not a pem"));
        assert!(!rest_server_cert_is_browser_compatible("not a pem"));
    }

    #[test]
    fn refresh_rest_server_cert_swaps_atomically() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let before = std::fs::read_to_string(server_cert_path(dir.path())).unwrap();
        refresh_rest_server_cert(dir.path()).unwrap();
        let after = std::fs::read_to_string(server_cert_path(dir.path())).unwrap();
        assert_ne!(before, after);
        assert!(rest_server_cert_has_localhost_san(&after));
    }

    #[test]
    fn refresh_rest_server_cert_errors_without_ca() {
        let dir = tempfile::tempdir().unwrap();
        assert!(refresh_rest_server_cert(dir.path()).is_err());
    }

    #[test]
    fn issue_cli_client_cert_creates_and_then_reuses() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let b1 = issue_cli_client_cert(dir.path(), "myhost").unwrap();
        assert!(b1.cert_pem.contains("BEGIN CERTIFICATE"));
        assert_eq!(cert_summary(&b1.cert_pem).unwrap().cn, "cli.myhost");
        let b2 = issue_cli_client_cert(dir.path(), "myhost").unwrap();
        assert_eq!(b1.cert_pem, b2.cert_pem, "second call must reuse on-disk");
    }

    #[test]
    fn issue_cli_client_cert_errors_without_ca() {
        let dir = tempfile::tempdir().unwrap();
        assert!(issue_cli_client_cert(dir.path(), "h").is_err());
    }

    #[test]
    fn load_cli_client_returns_none_until_issued() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_cli_client(dir.path()).is_none());
        init(dir.path()).unwrap();
        issue_cli_client_cert(dir.path(), "h").unwrap();
        assert!(load_cli_client(dir.path()).is_some());
    }

    #[test]
    fn pinned_bootstrap_verifier_accepts_matching_fp_and_rejects_other() {
        crate::tls::ensure_crypto_provider();
        let dir = tempfile::tempdir().unwrap();
        let (cert_pem, _) = load_or_init_bootstrap_cert(dir.path()).unwrap();
        let chain = parse_cert_chain(&cert_pem).unwrap();
        let actual_fp = spki_fingerprint_der(chain[0].as_ref()).unwrap();

        let v = pinned_bootstrap_verifier(actual_fp);
        let sn = rustls::pki_types::ServerName::try_from("mesh-bootstrap.orca.local").unwrap();
        let now = rustls::pki_types::UnixTime::now();
        assert!(v.verify_server_cert(&chain[0], &[], &sn, &[], now).is_ok());

        let v2 = pinned_bootstrap_verifier("0".repeat(32));
        assert!(
            v2.verify_server_cert(&chain[0], &[], &sn, &[], now)
                .is_err()
        );

        assert!(
            v.supported_verify_schemes()
                .contains(&rustls::SignatureScheme::ED25519)
        );
    }

    #[derive(Debug)]
    struct FixedCert(Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for FixedCert {
        fn resolve(
            &self,
            _: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(Arc::clone(&self.0))
        }
    }

    fn bootstrap_handshake(
        verifier: Arc<dyn rustls::client::danger::ServerCertVerifier>,
        cert: rustls::pki_types::CertificateDer<'static>,
        signing_key: &KeyPair,
    ) -> std::result::Result<(), rustls::Error> {
        let key_der =
            rustls::pki_types::PrivateKeyDer::try_from(signing_key.serialize_der().to_vec())
                .unwrap();
        let signer = crate::tls::crypto_provider()
            .key_provider
            .load_private_key(key_der)
            .unwrap();
        let ck = rustls::sign::CertifiedKey::new(vec![cert], signer);
        let server_cfg = crate::tls::server_config(crate::tls::TlsVersions::Tls13)
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(FixedCert(Arc::new(ck))));
        let client_cfg = crate::tls::client_config(crate::tls::TlsVersions::Tls13)
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        let sn = rustls::pki_types::ServerName::try_from("mesh-bootstrap.orca.local").unwrap();
        let mut client = rustls::ClientConnection::new(Arc::new(client_cfg), sn).unwrap();
        let mut server = rustls::ServerConnection::new(Arc::new(server_cfg)).unwrap();
        for _ in 0..16 {
            if !client.is_handshaking() && !server.is_handshaking() {
                return Ok(());
            }
            let mut buf = Vec::new();
            client.write_tls(&mut buf).unwrap();
            server.read_tls(&mut buf.as_slice()).unwrap();
            server.process_new_packets()?;
            let mut buf = Vec::new();
            server.write_tls(&mut buf).unwrap();
            client.read_tls(&mut buf.as_slice()).unwrap();
            client.process_new_packets()?;
        }
        Err(rustls::Error::General("handshake did not complete".into()))
    }

    fn bootstrap_cert_and_key(dir: &Path) -> (rustls::pki_types::CertificateDer<'static>, KeyPair) {
        let (cert_pem, key_pem) = load_or_init_bootstrap_cert(dir).unwrap();
        let chain = parse_cert_chain(&cert_pem).unwrap();
        (chain[0].clone(), KeyPair::from_pem(&key_pem).unwrap())
    }

    #[test]
    fn pinned_bootstrap_verifier_requires_proof_of_private_key() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = bootstrap_cert_and_key(dir.path());
        let fp = spki_fingerprint_der(cert.as_ref()).unwrap();
        let impostor = KeyPair::generate_ed25519().unwrap();

        assert!(
            bootstrap_handshake(pinned_bootstrap_verifier(fp.clone()), cert.clone(), &key).is_ok()
        );
        assert!(bootstrap_handshake(pinned_bootstrap_verifier(fp), cert, &impostor).is_err());
    }

    #[test]
    fn capturing_bootstrap_verifier_requires_proof_of_private_key() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = bootstrap_cert_and_key(dir.path());
        let impostor = KeyPair::generate_ed25519().unwrap();
        let slot = Arc::new(std::sync::Mutex::new(None));

        assert!(
            bootstrap_handshake(
                capturing_bootstrap_verifier(Arc::clone(&slot)),
                cert.clone(),
                &key
            )
            .is_ok()
        );
        assert!(bootstrap_handshake(capturing_bootstrap_verifier(slot), cert, &impostor).is_err());
    }

    #[test]
    fn capturing_bootstrap_verifier_stores_fp() {
        crate::tls::ensure_crypto_provider();
        let dir = tempfile::tempdir().unwrap();
        let (cert_pem, _) = load_or_init_bootstrap_cert(dir.path()).unwrap();
        let chain = parse_cert_chain(&cert_pem).unwrap();
        let expected = spki_fingerprint_der(chain[0].as_ref()).unwrap();
        let slot = Arc::new(std::sync::Mutex::new(None));
        let v = capturing_bootstrap_verifier(Arc::clone(&slot));
        let sn = rustls::pki_types::ServerName::try_from("mesh-bootstrap.orca.local").unwrap();
        let now = rustls::pki_types::UnixTime::now();
        v.verify_server_cert(&chain[0], &[], &sn, &[], now).unwrap();
        assert_eq!(slot.lock().unwrap().as_deref(), Some(expected.as_str()));
        assert!(
            v.supported_verify_schemes()
                .contains(&rustls::SignatureScheme::ED25519)
        );
    }

    #[test]
    fn ca_pinned_verifier_requires_the_pinned_ca_in_the_chain() {
        crate::tls::ensure_crypto_provider();
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let ca_pem = std::fs::read_to_string(mesh_ca_cert_path(dir.path())).unwrap();
        let ca_der = first_cert_der(&ca_pem).unwrap();
        let (cert_pem, _) = load_or_init_bootstrap_cert(dir.path()).unwrap();
        let leaf = first_cert_der(&cert_pem).unwrap();
        let sn = rustls::pki_types::ServerName::try_from("mesh-bootstrap.orca.local").unwrap();
        let now = rustls::pki_types::UnixTime::now();
        let slot = Arc::new(std::sync::Mutex::new(None));
        let good = ca_pinned_capturing_bootstrap_verifier(
            Arc::clone(&slot),
            mesh_ca_pin(&ca_pem).unwrap(),
        );
        good.verify_server_cert(&leaf, std::slice::from_ref(&ca_der), &sn, &[], now)
            .unwrap();
        assert!(slot.lock().unwrap().is_some());
        let slot = Arc::new(std::sync::Mutex::new(None));
        let bad = ca_pinned_capturing_bootstrap_verifier(Arc::clone(&slot), "00".repeat(32));
        assert!(
            bad.verify_server_cert(&leaf, std::slice::from_ref(&ca_der), &sn, &[], now)
                .is_err()
        );
        assert!(bad.verify_server_cert(&leaf, &[], &sn, &[], now).is_err());
        assert!(slot.lock().unwrap().is_none());
    }

    #[test]
    fn bootstrap_attestation_verifies_only_for_the_attested_fp() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let ca_pem = std::fs::read_to_string(mesh_ca_cert_path(dir.path())).unwrap();
        let sig = attest_bootstrap_fp(dir.path(), "fp-a").unwrap();
        verify_bootstrap_attestation(&ca_pem, "fp-a", &sig).unwrap();
        assert!(verify_bootstrap_attestation(&ca_pem, "fp-b", &sig).is_err());
        let other = tempfile::tempdir().unwrap();
        init_mesh_ca(other.path(), "34647a14a251e863cdf8dcee692f2915").unwrap();
        let other_pem = std::fs::read_to_string(mesh_ca_cert_path(other.path())).unwrap();
        assert!(verify_bootstrap_attestation(&other_pem, "fp-a", &sig).is_err());
    }

    #[test]
    fn ca_paths_and_plugin_paths_are_under_pki_dir() {
        let p = Path::new("/tmp/pkitest");
        assert!(ca_cert_path(p).ends_with("ca.cert.pem"));
        assert!(ca_key_path(p).ends_with("ca.key.pem"));
        assert!(server_cert_path(p).ends_with("server/node.cert.pem"));
        assert!(server_key_path(p).ends_with("server/node.key.pem"));
        assert!(plugin_cert_path(p, "x").ends_with("plugins/x/node.cert.pem"));
        assert!(plugin_key_path(p, "x").ends_with("plugins/x/node.key.pem"));
        assert!(cli_client_cert_path(p).ends_with("client.cert.pem"));
        assert!(cli_client_key_path(p).ends_with("client.key.pem"));
        assert!(bootstrap_pub_path(p).ends_with("bootstrap.pub.pem"));
        assert!(bootstrap_cert_path(p).ends_with("bootstrap.cert.pem"));
    }

    #[test]
    fn rest_server_cert_uses_ecdsa_p256() {
        // The REST server cert (browser-facing) must be ECDSA P-256 —
        // browsers (Firefox/Chrome) reject Ed25519 leaf certs in TLS
        // server auth and surface "Secure Connection Failed" with no
        // Advanced bypass. ecPublicKey OID: 1.2.840.10045.2.1.
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        init(pki).unwrap();
        let bundle = load_server(pki).unwrap();
        let chain = parse_cert_chain(&bundle.cert_pem).unwrap();
        let cert = Certificate::from_der(&chain[0]).unwrap();
        let oid = cert
            .tbs_certificate()
            .subject_public_key_info()
            .algorithm
            .oid
            .to_string();
        assert_eq!(
            oid, "1.2.840.10045.2.1",
            "expected ecPublicKey OID, got {oid}"
        );
    }

    #[test]
    fn retired_history_skips_blank_lines_and_missing_reads_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(retired_mesh_ca_fingerprints(dir.path()).unwrap().is_empty());
        std::fs::create_dir_all(mesh_dir(dir.path())).unwrap();
        std::fs::write(mesh_ca_retired_path(dir.path()), "\naa\n  \nbb\n\n").unwrap();
        assert_eq!(
            retired_mesh_ca_fingerprints(dir.path()).unwrap(),
            vec!["aa".to_owned(), "bb".to_owned()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_retired_history_refuses_rotation_and_keeps_the_history() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let retired = mesh_ca_retired_path(dir.path());
        std::fs::write(&retired, "aa\n").unwrap();
        std::fs::set_permissions(&retired, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&retired).is_ok() {
            return;
        }
        let (cert, key) = export_mesh_ca_keypair(dir.path()).unwrap();
        assert!(retired_mesh_ca_fingerprints(dir.path()).is_err());
        assert!(ensure_mesh_ca_not_retired(dir.path(), &cert).is_err());
        assert!(rotate_mesh_ca(dir.path()).is_err());
        let other = tempfile::tempdir().unwrap();
        init_mesh_ca(other.path(), "founder").unwrap();
        let (third, third_key) = export_mesh_ca_keypair(other.path()).unwrap();
        assert!(
            import_mesh_ca_state(dir.path(), &third, &third_key, Some(&cert), Some(&key)).is_err()
        );
        std::fs::set_permissions(&retired, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(&retired).unwrap(), "aa\n");
        assert_eq!(
            std::fs::read_to_string(mesh_ca_cert_path(dir.path())).unwrap(),
            cert
        );
    }

    #[test]
    fn retired_history_uses_its_own_tmp_name() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        std::fs::write(mesh_dir(dir.path()).join("ca.pem.tmp"), "keep").unwrap();
        rotate_mesh_ca(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(mesh_dir(dir.path()).join("ca.pem.tmp")).unwrap(),
            "keep"
        );
        assert!(!mesh_dir(dir.path()).join("ca.retired.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_creates_0600_and_never_follows_a_stale_tmp_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("x.cert.pem");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("x.cert.pem.tmp")).unwrap();
        atomic_write_pem(&target, "pem").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "pem");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!dir.path().join("x.cert.pem.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn import_mesh_ca_keypair_refuses_a_symlinked_key_path() {
        let src = tempfile::tempdir().unwrap();
        init_mesh_ca(src.path(), "founder").unwrap();
        let (cert_pem, key_pem) = export_mesh_ca_keypair(src.path()).unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mesh_dir(dst.path())).unwrap();
        std::fs::write(mesh_ca_cert_path(dst.path()), &cert_pem).unwrap();
        std::os::unix::fs::symlink(dst.path().join("elsewhere"), mesh_ca_key_path(dst.path()))
            .unwrap();
        let err = import_mesh_ca_keypair(dst.path(), &cert_pem, &key_pem).unwrap_err();
        assert!(format!("{err:#}").contains("symlink"), "got: {err:#}");
        assert!(!dst.path().join("elsewhere").exists());
    }

    #[test]
    fn retired_ca_is_refused_on_join_and_key_import() {
        let dir = tempfile::tempdir().unwrap();
        init_mesh_ca(dir.path(), "founder").unwrap();
        let (first, first_key) = export_mesh_ca_keypair(dir.path()).unwrap();
        rotate_mesh_ca(dir.path()).unwrap();
        let (current, _) = export_mesh_ca_keypair(dir.path()).unwrap();

        let err = install_joined_mesh_ca(dir.path(), &first).unwrap_err();
        assert!(format!("{err:#}").contains("retired"), "got: {err:#}");
        assert_eq!(
            std::fs::read_to_string(mesh_ca_cert_path(dir.path())).unwrap(),
            current
        );

        std::fs::write(mesh_ca_cert_path(dir.path()), &first).unwrap();
        std::fs::remove_file(mesh_ca_key_path(dir.path())).unwrap();
        let err = import_mesh_ca_keypair(dir.path(), &first, &first_key).unwrap_err();
        assert!(format!("{err:#}").contains("retired"), "got: {err:#}");
        assert!(!has_mesh_ca_key(dir.path()));

        let fresh = tempfile::tempdir().unwrap();
        install_joined_mesh_ca(fresh.path(), &current).unwrap();
        assert_eq!(
            std::fs::read_to_string(mesh_ca_cert_path(fresh.path())).unwrap(),
            current
        );
    }
}
