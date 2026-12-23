use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::{self, kx_group};

#[must_use]
pub fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: vec![
            kx_group::X25519MLKEM768,
            kx_group::X25519,
            kx_group::SECP256R1,
            kx_group::SECP384R1,
        ],
        ..aws_lc_rs::default_provider()
    }
}

pub fn ensure_crypto_provider() {
    drop(crypto_provider().install_default());
}

#[cfg(all(test, feature = "pki"))]
mod tests {
    use super::*;
    use rustls::crypto::SupportedKxGroup;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, NamedGroup, RootCertStore, ServerConfig};
    use rustls::{ServerConnection, version};
    use std::sync::Arc;

    const HOST: &str = "tls.test";

    fn server_config() -> anyhow::Result<(ServerConfig, CertificateDer<'static>)> {
        let (cert, key) = crate::pki::self_signed_cert(vec![HOST.to_owned()])?;
        let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(anyhow::Error::msg)?;
        let config = ServerConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_protocol_versions(&[&version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)?;
        Ok((config, cert))
    }

    fn negotiated_group(client_provider: CryptoProvider) -> anyhow::Result<Option<NamedGroup>> {
        let (server_cfg, cert) = server_config()?;
        let mut roots = RootCertStore::empty();
        roots.add(cert)?;
        let client_cfg = ClientConfig::builder_with_provider(Arc::new(client_provider))
            .with_protocol_versions(&[&version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut client = ClientConnection::new(Arc::new(client_cfg), ServerName::try_from(HOST)?)?;
        let mut server = ServerConnection::new(Arc::new(server_cfg))?;
        for _ in 0..16 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            let mut buf = Vec::new();
            client.write_tls(&mut buf)?;
            server.read_tls(&mut buf.as_slice())?;
            server.process_new_packets()?;
            let mut buf = Vec::new();
            server.write_tls(&mut buf)?;
            client.read_tls(&mut buf.as_slice())?;
            client.process_new_packets()?;
        }
        anyhow::ensure!(!client.is_handshaking(), "handshake did not complete");
        let server_group = server
            .negotiated_key_exchange_group()
            .map(SupportedKxGroup::name);
        let client_group = client
            .negotiated_key_exchange_group()
            .map(SupportedKxGroup::name);
        anyhow::ensure!(server_group == client_group, "peers disagree on the group");
        Ok(client_group)
    }

    #[test]
    fn handshake_negotiates_x25519mlkem768() -> anyhow::Result<()> {
        assert_eq!(
            negotiated_group(crypto_provider())?,
            Some(NamedGroup::X25519MLKEM768)
        );
        Ok(())
    }

    #[test]
    fn handshake_falls_back_to_x25519_for_a_classical_peer() -> anyhow::Result<()> {
        let classical = CryptoProvider {
            kx_groups: vec![kx_group::X25519],
            ..crypto_provider()
        };
        assert_eq!(negotiated_group(classical)?, Some(NamedGroup::X25519));
        Ok(())
    }
}
