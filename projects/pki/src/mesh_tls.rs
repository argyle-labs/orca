use anyhow::{Context, Result};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, ServerConfig};
use rustls_pemfile::certs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use tracing::{info, warn};
use utils::sync::LockExt;

pub fn mesh_server_config(pki_dir: &Path, alpn: &[&[u8]]) -> Result<ServerConfig> {
    mesh_config(pki_dir, Surface::Mesh, alpn)
}

pub fn certless_roster_server_config(pki_dir: &Path, alpn: &[&[u8]]) -> Result<ServerConfig> {
    mesh_config(pki_dir, Surface::CertlessRoster, alpn)
}

pub fn join_server_config(pki_dir: &Path, alpn: &[&[u8]]) -> Result<ServerConfig> {
    crate::load_or_init_bootstrap_cert(pki_dir).context("init bootstrap TLS cert")?;
    let mut config = tls::server_config(tls::TlsVersions::Tls13)?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(HotReloadResolver::new(pki_dir, Surface::Join)));
    config.alpn_protocols = alpn_list(alpn);
    Ok(config)
}

#[must_use]
pub fn alpn_list(protocols: &[&[u8]]) -> Vec<Vec<u8>> {
    protocols.iter().map(|p| p.to_vec()).collect()
}

fn mesh_config(pki_dir: &Path, surface: Surface, alpn: &[&[u8]]) -> Result<ServerConfig> {
    crate::load_or_init_bootstrap_cert(pki_dir).context("init bootstrap TLS cert")?;
    let verifier = HotReloadClientVerifier::new(pki_dir, surface == Surface::Mesh)?;
    let mut config = tls::server_config(tls::TlsVersions::Tls13)?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_cert_resolver(Arc::new(HotReloadResolver::new(pki_dir, surface)));
    config.session_storage = Arc::new(RevocationBoundSessions::new(pki_dir));
    config.alpn_protocols = alpn_list(alpn);
    Ok(config)
}

const RESUMABLE_SESSIONS: usize = 256;

#[derive(Debug)]
struct RevocationBoundSessions {
    revocations: PathBuf,
    sessions: StdMutex<(FileStamp, Arc<rustls::server::ServerSessionMemoryCache>)>,
}

impl RevocationBoundSessions {
    fn new(pki_dir: &Path) -> Self {
        let revocations = crate::revocation::revocations_path(pki_dir);
        let stamp = file_stamp(&revocations);
        Self {
            revocations,
            sessions: StdMutex::new((
                stamp,
                rustls::server::ServerSessionMemoryCache::new(RESUMABLE_SESSIONS),
            )),
        }
    }

    fn current(&self) -> Arc<rustls::server::ServerSessionMemoryCache> {
        let stamp = file_stamp(&self.revocations);
        let mut sessions = self.sessions.locked();
        if sessions.0 != stamp {
            *sessions = (
                stamp,
                rustls::server::ServerSessionMemoryCache::new(RESUMABLE_SESSIONS),
            );
        }
        Arc::clone(&sessions.1)
    }
}

impl rustls::server::StoresServerSessions for RevocationBoundSessions {
    fn put(&self, key: Vec<u8>, value: Vec<u8>) -> bool {
        self.current().put(key, value)
    }

    fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
        self.current().get(key)
    }

    fn take(&self, key: &[u8]) -> Option<Vec<u8>> {
        self.current().take(key)
    }

    fn can_cache(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Surface {
    Mesh,
    CertlessRoster,
    Join,
    Federation,
}

impl Surface {
    const fn serves_mesh(self) -> bool {
        matches!(self, Self::Mesh | Self::CertlessRoster)
    }

    const fn serves_bootstrap(self) -> bool {
        matches!(self, Self::CertlessRoster | Self::Join)
    }
}

pub fn mesh_client_config(bundle: &crate::NodeBundle, alpn: &[&[u8]]) -> Result<ClientConfig> {
    let certified = crate::certified_key(&bundle.cert_pem, &bundle.key_pem)
        .context("build mesh client TLS config")?;
    let roots = crate::ca_root_store(&bundle.ca_cert_pem)?;
    let webpki = rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(tls::crypto_provider()),
    )
    .build()
    .context("build mesh server cert verifier")?;
    let mut config = tls::client_config(tls::TlsVersions::Tls13)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(RevocationChecked(webpki)))
        .with_client_cert_resolver(crate::single_cert_resolver(certified));
    config.alpn_protocols = alpn_list(alpn);
    Ok(config)
}

#[derive(Debug)]
pub(crate) struct RevocationChecked<V: ?Sized>(pub(crate) Arc<V>);

pub(crate) fn refuse_revoked(
    end_entity: &rustls::pki_types::CertificateDer<'_>,
) -> Result<(), rustls::Error> {
    if crate::revocation::is_revoked(end_entity.as_ref()) {
        return Err(rustls::Error::InvalidCertificate(
            rustls::CertificateError::Revoked,
        ));
    }
    Ok(())
}

impl<V: rustls::client::danger::ServerCertVerifier + ?Sized>
    rustls::client::danger::ServerCertVerifier for RevocationChecked<V>
{
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        server_name: &rustls::pki_types::ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let verified = self.0.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        refuse_revoked(end_entity)?;
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[derive(Debug)]
pub(crate) struct HotReloadResolver {
    pki_dir: PathBuf,
    surface: Surface,
    mesh_server: CachedKey,
    bootstrap: CachedKey,
    federation: CachedKey,
}

type FileStamp = Option<(std::time::SystemTime, u64)>;

type CachedSlot = Option<(Vec<FileStamp>, Arc<rustls::sign::CertifiedKey>)>;

#[derive(Debug, Default)]
struct CachedKey(StdMutex<CachedSlot>);

fn file_stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl CachedKey {
    fn slot(&self) -> std::sync::MutexGuard<'_, CachedSlot> {
        self.0.locked()
    }

    fn get_or_load(
        &self,
        files: &[PathBuf],
        load: impl FnOnce() -> Result<Arc<rustls::sign::CertifiedKey>>,
    ) -> Result<Arc<rustls::sign::CertifiedKey>> {
        let stamps: Vec<FileStamp> = files.iter().map(|p| file_stamp(p)).collect();
        let cached = self
            .slot()
            .as_ref()
            .filter(|(seen, _)| *seen == stamps)
            .map(|(_, key)| Arc::clone(key));
        if let Some(key) = cached {
            return Ok(key);
        }
        let key = load()?;
        *self.slot() = Some((stamps, Arc::clone(&key)));
        Ok(key)
    }
}

impl HotReloadResolver {
    pub(crate) fn new(pki_dir: &Path, surface: Surface) -> Self {
        Self {
            pki_dir: pki_dir.to_path_buf(),
            surface,
            mesh_server: CachedKey::default(),
            bootstrap: CachedKey::default(),
            federation: CachedKey::default(),
        }
    }

    fn load_mesh_server_ck(&self) -> Result<Arc<rustls::sign::CertifiedKey>> {
        let cert_path = crate::mesh_server_cert_path(&self.pki_dir);
        let key_path = crate::mesh_server_key_path(&self.pki_dir);
        self.mesh_server
            .get_or_load(&[cert_path.clone(), key_path.clone()], || {
                let cert_pem =
                    std::fs::read_to_string(&cert_path).context("read mesh server cert")?;
                let key_pem = crate::read_key_file(&key_path).context("read mesh server key")?;
                crate::certified_key(&cert_pem, &key_pem)
            })
    }

    fn load_bootstrap_ck(&self) -> Result<Arc<rustls::sign::CertifiedKey>> {
        self.load_with_ca(
            &self.bootstrap,
            &crate::bootstrap_cert_path(&self.pki_dir),
            &crate::bootstrap_key_path(&self.pki_dir),
        )
    }

    fn load_federation_ck(&self) -> Result<Arc<rustls::sign::CertifiedKey>> {
        self.load_with_ca(
            &self.federation,
            &crate::mesh_server_cert_path(&self.pki_dir),
            &crate::mesh_server_key_path(&self.pki_dir),
        )
    }

    fn load_with_ca(
        &self,
        cache: &CachedKey,
        cert_path: &Path,
        key_path: &Path,
    ) -> Result<Arc<rustls::sign::CertifiedKey>> {
        let ca_path = crate::mesh_ca_cert_path(&self.pki_dir);
        cache.get_or_load(
            &[
                cert_path.to_path_buf(),
                key_path.to_path_buf(),
                ca_path.clone(),
            ],
            || {
                let mut cert_pem = std::fs::read_to_string(cert_path)
                    .with_context(|| format!("read {}", cert_path.display()))?;
                let key_pem = crate::read_key_file(key_path)
                    .with_context(|| format!("read {}", key_path.display()))?;
                if let Ok(ca_pem) = std::fs::read_to_string(&ca_path) {
                    cert_pem.push('\n');
                    cert_pem.push_str(&ca_pem);
                }
                crate::certified_key(&cert_pem, &key_pem)
            },
        )
    }
}

impl rustls::server::ResolvesServerCert for HotReloadResolver {
    fn resolve(
        &self,
        client_hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let sni = client_hello.server_name()?;
        match sni {
            s if self.surface == Surface::Federation
                && crate::mesh_compat::accepts_server_sni(s) =>
            {
                self.load_federation_ck().ok()
            }
            s if self.surface.serves_mesh() && crate::mesh_compat::accepts_server_sni(s) => {
                self.load_mesh_server_ck().ok()
            }
            s if self.surface.serves_bootstrap()
                && crate::mesh_compat::accepts_bootstrap_sni(s) =>
            {
                self.load_bootstrap_ck().ok()
            }
            _ => None,
        }
    }
}

#[derive(Debug)]
struct HotReloadClientVerifier {
    pki_dir: PathBuf,
    mandatory: bool,
    state: StdMutex<VerifierState>,
    revoked: StdMutex<(FileStamp, Arc<[crate::revocation::Revocation]>)>,
}

#[derive(Debug)]
struct VerifierState {
    inner: Arc<dyn rustls::server::danger::ClientCertVerifier>,
    mesh_mtime: Option<std::time::SystemTime>,
    prev_mtime: Option<std::time::SystemTime>,
}

impl HotReloadClientVerifier {
    fn new(pki_dir: &Path, mandatory: bool) -> Result<Self> {
        let inner = Self::build(pki_dir, mandatory)?;
        let mesh_mtime = std::fs::metadata(crate::mesh_ca_cert_path(pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let prev_mtime = std::fs::metadata(crate::mesh_ca_previous_cert_path(pki_dir))
            .and_then(|m| m.modified())
            .ok();
        Ok(Self {
            pki_dir: pki_dir.to_path_buf(),
            mandatory,
            state: StdMutex::new(VerifierState {
                inner,
                mesh_mtime,
                prev_mtime,
            }),
            revoked: StdMutex::new((None, Arc::default())),
        })
    }

    fn build(
        pki_dir: &Path,
        mandatory: bool,
    ) -> Result<Arc<dyn rustls::server::danger::ClientCertVerifier>> {
        let cur_ca = std::fs::read_to_string(crate::mesh_ca_cert_path(pki_dir))
            .context("this node holds no mesh CA, so it has no mesh port")?;
        let mut roots = rustls::RootCertStore::empty();
        for der in certs(&mut cur_ca.as_bytes()) {
            roots.add(der.context("parsing current mesh CA cert")?)?;
        }
        if let Ok(prev) = std::fs::read_to_string(crate::mesh_ca_previous_cert_path(pki_dir)) {
            for der in certs(&mut prev.as_bytes()) {
                roots.add(der.context("parsing previous mesh CA cert")?)?;
            }
        }
        anyhow::ensure!(!roots.is_empty(), "the mesh CA file holds no certificate");
        let builder = WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(tls::crypto_provider()),
        );
        let builder = if mandatory {
            builder
        } else {
            builder.allow_unauthenticated()
        };
        builder.build().context("build mesh client cert verifier")
    }

    fn current(&self) -> Arc<dyn rustls::server::danger::ClientCertVerifier> {
        let mesh_mtime = std::fs::metadata(crate::mesh_ca_cert_path(&self.pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let prev_mtime = std::fs::metadata(crate::mesh_ca_previous_cert_path(&self.pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let mut state = self.state.locked();
        if state.mesh_mtime != mesh_mtime || state.prev_mtime != prev_mtime {
            match Self::build(&self.pki_dir, self.mandatory) {
                Ok(v) => {
                    state.inner = v;
                    state.mesh_mtime = mesh_mtime;
                    state.prev_mtime = prev_mtime;
                    info!("[mesh] reloaded mesh client cert verifier (CA changed on disk)");
                }
                Err(e) => warn!("[mesh] mesh CA reload failed: {e:#}; using cached verifier"),
            }
        }
        Arc::clone(&state.inner)
    }

    fn revoked(&self) -> Arc<[crate::revocation::Revocation]> {
        let path = crate::revocation::revocations_path(&self.pki_dir);
        let stamp = file_stamp(&path);
        let mut cached = self.revoked.locked();
        if cached.0 != stamp {
            *cached = (
                stamp,
                Arc::from(crate::revocation::read_revocations(&self.pki_dir)),
            );
        }
        Arc::clone(&cached.1)
    }
}

impl rustls::server::danger::ClientCertVerifier for HotReloadClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        let verified = self
            .current()
            .verify_client_cert(end_entity, intermediates, now)?;
        if crate::revocation::set_covers(&self.revoked(), end_entity.as_ref()) {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Revoked,
            ));
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.current().verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.current().verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        tls::crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        self.mandatory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn supported_verify_schemes_are_advertised() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let verifier = HotReloadClientVerifier::new(pki.path(), true).expect("verifier");
        let schemes =
            rustls::server::danger::ClientCertVerifier::supported_verify_schemes(&verifier);
        assert!(!schemes.is_empty());
    }

    #[test]
    fn a_node_without_a_mesh_ca_has_no_mesh_server_config() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        assert!(mesh_server_config(pki.path(), &[]).is_err());
        assert!(certless_roster_server_config(pki.path(), &[]).is_err());
        assert!(join_server_config(pki.path(), &[]).is_ok());
    }

    #[test]
    fn resolver_loads_server_and_bootstrap_certified_keys() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        mesh_server_config(pki.path(), &[]).expect("server config");

        let resolver = HotReloadResolver::new(pki.path(), Surface::CertlessRoster);
        let server_ck = resolver.load_mesh_server_ck().expect("server ck");
        assert!(
            !server_ck.cert.is_empty(),
            "server certified key must carry a non-empty chain"
        );
        let boot_ck = resolver.load_bootstrap_ck().expect("bootstrap ck");
        assert!(
            !boot_ck.cert.is_empty(),
            "bootstrap certified key must carry a non-empty chain"
        );
        let ca_pem =
            std::fs::read_to_string(crate::mesh_ca_cert_path(pki.path())).expect("read ca");
        assert_eq!(boot_ck.cert.len(), 2);
        assert_eq!(
            crate::mesh_ca_pin_der(boot_ck.cert[1].as_ref()),
            crate::mesh_ca_pin(&ca_pem).unwrap()
        );
    }

    #[test]
    fn the_federation_resolver_chains_the_mesh_ca_and_follows_rotation() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let resolver = HotReloadResolver::new(pki.path(), Surface::Federation);
        let first = resolver.load_federation_ck().expect("federation ck");
        assert_eq!(first.cert.len(), 2);
        crate::reissue_mesh_server_cert(pki.path(), "test-host").expect("reissue");
        let rotated = resolver.load_federation_ck().expect("federation ck");
        assert_ne!(first.cert, rotated.cert);
    }

    #[test]
    fn resolver_missing_files_error() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let resolver = HotReloadResolver::new(pki.path(), Surface::CertlessRoster);
        assert!(
            resolver.load_mesh_server_ck().is_err(),
            "loading a server cert with no files on disk must error"
        );
    }

    #[test]
    fn resolver_reuses_the_cached_key_until_a_file_changes() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let resolver = HotReloadResolver::new(pki.path(), Surface::CertlessRoster);
        let first = resolver.load_mesh_server_ck().expect("server ck");
        let again = resolver.load_mesh_server_ck().expect("server ck");
        assert!(Arc::ptr_eq(&first, &again));

        crate::reissue_mesh_server_cert(pki.path(), "test-host").expect("reissue");
        let rotated = resolver.load_mesh_server_ck().expect("server ck");
        assert!(!Arc::ptr_eq(&first, &rotated));
        assert_ne!(first.cert, rotated.cert);
    }

    #[test]
    fn verifier_accepts_mesh_issued_rejects_foreign_cert() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        crate::load_or_init_bootstrap_cert(pki.path()).expect("bootstrap cert");

        let verifier = HotReloadClientVerifier::new(pki.path(), true).expect("verifier");
        let now = rustls::pki_types::UnixTime::now();

        let client_pem =
            std::fs::read_to_string(crate::mesh_client_cert_path(pki.path())).expect("read");
        let client_der = certs(&mut client_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &client_der,
            &[],
            now,
        )
        .expect("mesh-issued client cert must verify");

        let boot_pem =
            std::fs::read_to_string(crate::bootstrap_cert_path(pki.path())).expect("read");
        let boot_der = certs(&mut boot_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        let rejected = rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &boot_der,
            &[],
            now,
        );
        assert!(
            rejected.is_err(),
            "a cert not signed by the mesh CA must be rejected"
        );
    }

    fn mesh_client_fixture() -> (
        tempfile::TempDir,
        HotReloadClientVerifier,
        String,
        rustls::pki_types::CertificateDer<'static>,
    ) {
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let verifier = HotReloadClientVerifier::new(pki.path(), true).expect("verifier");
        let client_pem =
            std::fs::read_to_string(crate::mesh_client_cert_path(pki.path())).expect("read");
        let client_der = certs(&mut client_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        (pki, verifier, client_pem, client_der)
    }

    #[test]
    fn verifier_rejects_an_expired_mesh_issued_cert() {
        tls::ensure_crypto_provider();
        let (_pki, verifier, client_pem, client_der) = mesh_client_fixture();
        let days = crate::cert_days_remaining(&client_pem).expect("days");
        let after_expiry = rustls::pki_types::UnixTime::since_unix_epoch(Duration::from_secs(
            u64::try_from(utils::time::now().unix_seconds() + (days + 2) * 86_400).unwrap(),
        ));
        let rejected = rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &client_der,
            &[],
            after_expiry,
        );
        assert!(rejected.is_err(), "an expired mesh cert must be rejected");
    }

    #[test]
    fn a_revoked_serial_fails_the_handshake_right_after_revocation() {
        tls::ensure_crypto_provider();
        let (pki, verifier, client_pem, client_der) = mesh_client_fixture();
        let now = rustls::pki_types::UnixTime::now();
        let verify = || {
            rustls::server::danger::ClientCertVerifier::verify_client_cert(
                &verifier,
                &client_der,
                &[],
                now,
            )
        };
        verify().expect("accepted before revocation");
        let window = crate::leaf::LeafWindow::of_pem(&client_pem).expect("window");
        crate::revocation::write_revocations(
            pki.path(),
            &[crate::revocation::Revocation::of_serial(&window)],
        )
        .expect("revoke");
        assert!(matches!(
            verify(),
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Revoked
            ))
        ));
    }

    #[test]
    fn verifier_keeps_trusting_the_previous_ca_during_rotation_overlap() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let old_pem =
            std::fs::read_to_string(crate::mesh_client_cert_path(pki.path())).expect("read");
        crate::rotate_mesh_ca(pki.path()).expect("rotate");
        crate::reissue_mesh_client_cert(pki.path(), "test-host").expect("reissue");
        let new_pem =
            std::fs::read_to_string(crate::mesh_client_cert_path(pki.path())).expect("read");
        let verifier = HotReloadClientVerifier::new(pki.path(), true).expect("verifier");
        let now = rustls::pki_types::UnixTime::now();
        for pem in [&old_pem, &new_pem] {
            let der = certs(&mut pem.as_bytes())
                .next()
                .expect("cert")
                .expect("der");
            rustls::server::danger::ClientCertVerifier::verify_client_cert(
                &verifier,
                &der,
                &[],
                now,
            )
            .expect("old and new CA leaves both verify during the overlap");
        }
    }

    #[test]
    fn the_mesh_verifier_requires_a_client_cert() {
        use rustls::server::danger::ClientCertVerifier;
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let verifier = HotReloadClientVerifier::new(pki.path(), true).expect("verifier");
        assert!(verifier.root_hint_subjects().is_empty());
        assert!(verifier.offer_client_auth());
        assert!(verifier.client_auth_mandatory());
        let certless = HotReloadClientVerifier::new(pki.path(), false).expect("verifier");
        assert!(!certless.client_auth_mandatory());
    }

    #[test]
    fn each_surface_answers_only_its_own_names() {
        assert!(Surface::Mesh.serves_mesh() && !Surface::Mesh.serves_bootstrap());
        assert!(!Surface::Join.serves_mesh() && Surface::Join.serves_bootstrap());
        assert!(
            Surface::CertlessRoster.serves_mesh() && Surface::CertlessRoster.serves_bootstrap()
        );
    }
}
