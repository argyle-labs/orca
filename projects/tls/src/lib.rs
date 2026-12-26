use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::{ClientConfig, ConfigBuilder, ServerConfig, SupportedProtocolVersion, WantsVerifier};
use std::sync::Arc;

static TLS13_ONLY: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersions {
    Tls13,
    Tls12And13,
}

impl TlsVersions {
    fn protocols(self) -> &'static [&'static SupportedProtocolVersion] {
        match self {
            Self::Tls13 => TLS13_ONLY,
            Self::Tls12And13 => rustls::DEFAULT_VERSIONS,
        }
    }
}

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

pub fn client_config(
    versions: TlsVersions,
) -> Result<ConfigBuilder<ClientConfig, WantsVerifier>, rustls::Error> {
    ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
        .with_protocol_versions(versions.protocols())
}

pub fn server_config(
    versions: TlsVersions,
) -> Result<ConfigBuilder<ServerConfig, WantsVerifier>, rustls::Error> {
    ServerConfig::builder_with_provider(Arc::new(crypto_provider()))
        .with_protocol_versions(versions.protocols())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::crypto::SupportedKxGroup;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{ClientConnection, HandshakeKind, NamedGroup, RootCertStore, ServerConnection};

    const HOST: &str = "tls.test";

    struct Negotiated {
        group: Option<NamedGroup>,
        kind: Option<HandshakeKind>,
    }

    struct TestKey {
        pkcs8: Vec<u8>,
        pair: ::aws_lc_rs::signature::Ed25519KeyPair,
    }

    impl rcgen::PublicKeyData for TestKey {
        fn der_bytes(&self) -> &[u8] {
            ::aws_lc_rs::signature::KeyPair::public_key(&self.pair).as_ref()
        }

        fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
            &rcgen::PKCS_ED25519
        }
    }

    impl rcgen::SigningKey for TestKey {
        fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
            Ok(self.pair.sign(msg).as_ref().to_vec())
        }
    }

    fn test_key() -> anyhow::Result<TestKey> {
        let pkcs8 = ::aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(
            &::aws_lc_rs::rand::SystemRandom::new(),
        )
        .map_err(|_| anyhow::anyhow!("generate ed25519 key"))?
        .as_ref()
        .to_vec();
        let pair = ::aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|_| anyhow::anyhow!("load ed25519 key"))?;
        Ok(TestKey { pkcs8, pair })
    }

    fn tls13_server() -> anyhow::Result<(ServerConfig, CertificateDer<'static>)> {
        let key = test_key()?;
        let mut params = rcgen::CertificateParams::new(vec![HOST.to_owned()])?;
        params.serial_number = Some(rcgen::SerialNumber::from(vec![1]));
        let cert = params.self_signed(&key)?.der().clone();
        let key = PrivateKeyDer::try_from(key.pkcs8).map_err(anyhow::Error::msg)?;
        let config = server_config(TlsVersions::Tls13)?
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)?;
        Ok((config, cert))
    }

    fn client_for(
        provider: CryptoProvider,
        versions: &[&'static SupportedProtocolVersion],
        server_cert: CertificateDer<'static>,
    ) -> anyhow::Result<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(server_cert)?;
        Ok(ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(versions)?
            .with_root_certificates(roots)
            .with_no_client_auth())
    }

    fn negotiate(client_provider: CryptoProvider) -> anyhow::Result<Negotiated> {
        let (server_cfg, cert) = tls13_server()?;
        let client_cfg = client_for(client_provider, TlsVersions::Tls13.protocols(), cert)?;
        handshake(server_cfg, client_cfg)
    }

    fn handshake(server_cfg: ServerConfig, client_cfg: ClientConfig) -> anyhow::Result<Negotiated> {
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
        Ok(Negotiated {
            group: client_group,
            kind: client.handshake_kind(),
        })
    }

    #[test]
    fn handshake_negotiates_x25519mlkem768() -> anyhow::Result<()> {
        let negotiated = negotiate(crypto_provider())?;
        assert_eq!(negotiated.group, Some(NamedGroup::X25519MLKEM768));
        assert_eq!(negotiated.kind, Some(HandshakeKind::Full));
        Ok(())
    }

    #[test]
    fn handshake_falls_back_to_x25519_for_a_classical_peer() -> anyhow::Result<()> {
        let classical = CryptoProvider {
            kx_groups: vec![kx_group::X25519],
            ..crypto_provider()
        };
        assert_eq!(negotiate(classical)?.group, Some(NamedGroup::X25519));
        Ok(())
    }

    #[test]
    fn a_client_that_prefers_x25519_is_given_x25519_without_a_retry() -> anyhow::Result<()> {
        let x25519_first = CryptoProvider {
            kx_groups: vec![kx_group::X25519, kx_group::X25519MLKEM768],
            ..crypto_provider()
        };
        let negotiated = negotiate(x25519_first)?;
        assert_eq!(negotiated.group, Some(NamedGroup::X25519));
        assert_eq!(negotiated.kind, Some(HandshakeKind::Full));
        Ok(())
    }

    #[test]
    fn a_pq_capable_client_with_only_an_x25519_share_is_retried_into_x25519mlkem768()
    -> anyhow::Result<()> {
        use rustls::client::{ClientSessionMemoryCache, ClientSessionStore, Resumption};

        let (server_cfg, cert) = tls13_server()?;
        let mut client_cfg = client_for(crypto_provider(), TlsVersions::Tls13.protocols(), cert)?;
        let hints = ClientSessionMemoryCache::new(1);
        hints.set_kx_hint(ServerName::try_from(HOST)?, NamedGroup::X25519);
        client_cfg.resumption = Resumption::store(Arc::new(hints));
        let negotiated = handshake(server_cfg, client_cfg)?;
        assert_eq!(negotiated.group, Some(NamedGroup::X25519MLKEM768));
        assert_eq!(
            negotiated.kind,
            Some(HandshakeKind::FullWithHelloRetryRequest)
        );
        Ok(())
    }

    #[test]
    fn a_tls13_server_refuses_a_tls12_only_client() {
        let (server_cfg, cert) = tls13_server().unwrap();
        let client_cfg = client_for(crypto_provider(), &[&rustls::version::TLS12], cert).unwrap();
        assert!(handshake(server_cfg, client_cfg).is_err());
    }
}
