use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme,
};
use std::path::Path;
use std::sync::Arc;

pub type AdmittedCaPins = fn() -> Vec<String>;

pub fn federation_client_config(
    bundle: &crate::NodeBundle,
    ca_fp: &str,
    alpn: &[&[u8]],
) -> Result<ClientConfig> {
    let chain = format!("{}\n{}", bundle.cert_pem, bundle.ca_cert_pem);
    let certified = crate::certified_key(&chain, &bundle.key_pem)
        .context("build federation client TLS config")?;
    let mut config = tls::client_config(tls::TlsVersions::Tls13)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCa {
            pins: CaPins::Fixed(ca_fp.to_owned()),
        }))
        .with_client_cert_resolver(crate::single_cert_resolver(certified));
    config.alpn_protocols = crate::mesh_tls::alpn_list(alpn);
    Ok(config)
}

pub fn federation_server_config(
    pki_dir: &Path,
    admitted: AdmittedCaPins,
    alpn: &[&[u8]],
) -> Result<ServerConfig> {
    anyhow::ensure!(
        crate::mesh_ca_cert_path(pki_dir).exists(),
        "this node holds no mesh CA, so it has no mesh port"
    );
    let resolver =
        crate::mesh_tls::HotReloadResolver::new(pki_dir, crate::mesh_tls::Surface::Federation);
    let mut config = tls::server_config(tls::TlsVersions::Tls13)?
        .with_client_cert_verifier(Arc::new(PinnedCa {
            pins: CaPins::Admitted(admitted),
        }))
        .with_cert_resolver(Arc::new(resolver));
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    config.alpn_protocols = crate::mesh_tls::alpn_list(alpn);
    Ok(config)
}

#[must_use]
pub fn chain_ca_fp(intermediates: &[CertificateDer<'_>]) -> Option<String> {
    intermediates
        .last()
        .map(|ca| crate::mesh_ca_pin_der(ca.as_ref()))
}

fn pinned_roots(
    intermediates: &[CertificateDer<'_>],
    pins: &[String],
) -> Result<Arc<rustls::RootCertStore>, rustls::Error> {
    let ca = intermediates
        .last()
        .filter(|ca| pins.contains(&crate::mesh_ca_pin_der(ca.as_ref())))
        .ok_or(rustls::Error::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer,
        ))?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.clone().into_owned())?;
    Ok(Arc::new(roots))
}

fn other_error(e: impl std::fmt::Display) -> rustls::Error {
    rustls::Error::General(e.to_string())
}

#[derive(Debug)]
enum CaPins {
    Fixed(String),
    Admitted(AdmittedCaPins),
}

#[derive(Debug)]
struct PinnedCa {
    pins: CaPins,
}

impl PinnedCa {
    fn roots(
        &self,
        intermediates: &[CertificateDer<'_>],
    ) -> Result<Arc<rustls::RootCertStore>, rustls::Error> {
        match &self.pins {
            CaPins::Fixed(ca_fp) => pinned_roots(intermediates, std::slice::from_ref(ca_fp)),
            CaPins::Admitted(admitted) => pinned_roots(intermediates, &admitted()),
        }
    }
}

impl ServerCertVerifier for PinnedCa {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        rustls::client::WebPkiServerVerifier::builder_with_provider(
            self.roots(intermediates)?,
            Arc::new(tls::crypto_provider()),
        )
        .build()
        .map_err(other_error)?
        .verify_server_cert(end_entity, &[], server_name, ocsp_response, now)?;
        crate::mesh_tls::refuse_revoked(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "federation speaks TLS 1.3 only".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &tls::crypto_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        tls::crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for PinnedCa {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        rustls::server::WebPkiClientVerifier::builder_with_provider(
            self.roots(intermediates)?,
            Arc::new(tls::crypto_provider()),
        )
        .build()
        .map_err(other_error)?
        .verify_client_cert(end_entity, &[], now)?;
        crate::mesh_tls::refuse_revoked(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        ServerCertVerifier::verify_tls12_signature(self, message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        ServerCertVerifier::verify_tls13_signature(self, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ServerCertVerifier::supported_verify_schemes(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pinned_ca_is_trusted() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let ca_pem = std::fs::read_to_string(crate::mesh_ca_cert_path(pki.path())).expect("ca");
        let ca = crate::first_cert_der(&ca_pem).expect("der");
        let pin = crate::mesh_ca_pin(&ca_pem).expect("pin");
        assert!(pinned_roots(std::slice::from_ref(&ca), std::slice::from_ref(&pin)).is_ok());
        assert!(pinned_roots(std::slice::from_ref(&ca), &["other".to_owned()]).is_err());
        assert!(pinned_roots(&[], std::slice::from_ref(&pin)).is_err());
        assert_eq!(chain_ca_fp(std::slice::from_ref(&ca)), Some(pin));
    }

    #[test]
    fn a_revoked_client_leaf_is_refused_even_under_a_pinned_ca() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "fed-host").expect("init mesh ca");
        let ca_pem = std::fs::read_to_string(crate::mesh_ca_cert_path(pki.path())).expect("ca");
        let ca = crate::first_cert_der(&ca_pem).expect("der");
        let client_pem =
            std::fs::read_to_string(crate::mesh_client_cert_path(pki.path())).expect("client");
        let leaf = crate::parse_cert_chain(&client_pem).expect("chain")[0].clone();
        let verifier = PinnedCa {
            pins: CaPins::Fixed(crate::mesh_ca_pin(&ca_pem).expect("pin")),
        };
        let now = UnixTime::now();
        assert!(
            verifier
                .verify_client_cert(&leaf, std::slice::from_ref(&ca), now)
                .is_ok()
        );
        let window = crate::leaf::LeafWindow::of_der(leaf.as_ref()).expect("window");
        crate::revocation::install(vec![crate::revocation::Revocation::of_serial(&window)]);
        let refused = verifier.verify_client_cert(&leaf, std::slice::from_ref(&ca), now);
        crate::revocation::install(Vec::new());
        assert!(matches!(
            refused,
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Revoked
            ))
        ));
    }

    fn none_admitted() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn the_federation_server_never_resumes_a_session() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        crate::init_mesh_ca(pki.path(), "fed-host").expect("init mesh ca");
        let config = federation_server_config(pki.path(), none_admitted, &[]).expect("config");
        assert_eq!(config.send_tls13_tickets, 0);
        assert!(!config.session_storage.can_cache());
    }
}
