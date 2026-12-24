use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use rustls::ClientConfig;
use rustls::pki_types::{InvalidDnsNameError, ServerName};
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};
use x509_cert::Certificate;
use x509_cert::der::Decode;
use x509_cert::der::oid::db::rfc5912;

#[derive(Debug, Clone)]
pub(crate) struct MakeRustlsConnect {
    config: Arc<ClientConfig>,
}

impl MakeRustlsConnect {
    #[must_use]
    pub(crate) fn new(config: ClientConfig) -> Self {
        Self {
            config: Arc::new(config),
        }
    }
}

impl<S> MakeTlsConnect<S> for MakeRustlsConnect
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Stream = RustlsStream<S>;
    type TlsConnect = RustlsConnect;
    type Error = InvalidDnsNameError;

    fn make_tls_connect(&mut self, domain: &str) -> Result<RustlsConnect, InvalidDnsNameError> {
        Ok(RustlsConnect {
            config: Arc::clone(&self.config),
            server_name: ServerName::try_from(domain)?.to_owned(),
        })
    }
}

#[derive(Debug)]
pub(crate) struct RustlsConnect {
    config: Arc<ClientConfig>,
    server_name: ServerName<'static>,
}

impl<S> TlsConnect<S> for RustlsConnect
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Stream = RustlsStream<S>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<RustlsStream<S>>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        Box::pin(async move {
            tokio_rustls::TlsConnector::from(self.config)
                .connect(self.server_name, stream)
                .await
                .map(RustlsStream)
        })
    }
}

#[derive(Debug)]
pub(crate) struct RustlsStream<S>(tokio_rustls::client::TlsStream<S>);

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for RustlsStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for RustlsStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> TlsStream for RustlsStream<S> {
    fn channel_binding(&self) -> ChannelBinding {
        self.0
            .get_ref()
            .1
            .peer_certificates()
            .and_then(<[_]>::first)
            .and_then(|leaf| tls_server_end_point(leaf.as_ref()))
            .map_or_else(ChannelBinding::none, ChannelBinding::tls_server_end_point)
    }
}

fn tls_server_end_point(cert_der: &[u8]) -> Option<Vec<u8>> {
    let cert = Certificate::from_der(cert_der).ok()?;
    let digest = match cert.signature_algorithm().oid {
        rfc5912::MD_5_WITH_RSA_ENCRYPTION
        | rfc5912::SHA_1_WITH_RSA_ENCRYPTION
        | rfc5912::SHA_256_WITH_RSA_ENCRYPTION
        | rfc5912::ECDSA_WITH_SHA_256 => Sha256::digest(cert_der).to_vec(),
        rfc5912::ECDSA_WITH_SHA_224 | rfc5912::SHA_224_WITH_RSA_ENCRYPTION => {
            Sha224::digest(cert_der).to_vec()
        }
        rfc5912::SHA_384_WITH_RSA_ENCRYPTION | rfc5912::ECDSA_WITH_SHA_384 => {
            Sha384::digest(cert_der).to_vec()
        }
        rfc5912::SHA_512_WITH_RSA_ENCRYPTION | rfc5912::ECDSA_WITH_SHA_512 => {
            Sha512::digest(cert_der).to_vec()
        }
        _ => return None,
    };
    Some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::RootCertStore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use utils::tls::{TlsVersions, client_config, server_config};

    #[test]
    fn end_point_hash_follows_the_signature_hash() {
        let (p256, _) = utils::pki::self_signed_cert(vec!["db.test".to_owned()]).unwrap();
        assert_eq!(
            tls_server_end_point(p256.as_ref()),
            Some(Sha256::digest(p256.as_ref()).to_vec())
        );
        assert_eq!(tls_server_end_point(b"not a cert"), None);
    }

    #[tokio::test]
    async fn the_adapter_connects_to_a_server_its_roots_trust() {
        utils::tls::ensure_crypto_provider();
        let (cert, key) = utils::pki::self_signed_cert(vec!["db.test".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der().to_vec()).unwrap();
        let server = server_config(TlsVersions::Tls12And13)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let client = client_config(TlsVersions::Tls12And13)
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let (dialer, listener) = tokio::io::duplex(16 * 1024);
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let echoed = tokio::spawn(async move {
            let mut tls = acceptor.accept(listener).await.unwrap();
            let mut byte = [0_u8; 1];
            tls.read_exact(&mut byte).await.unwrap();
            byte
        });
        let mut make = MakeRustlsConnect::new(client);
        let connect =
            <MakeRustlsConnect as MakeTlsConnect<tokio::io::DuplexStream>>::make_tls_connect(
                &mut make, "db.test",
            )
            .unwrap();
        let mut stream = connect.connect(dialer).await.unwrap();
        stream.write_all(b"x").await.unwrap();
        stream.flush().await.unwrap();
        assert_eq!(echoed.await.unwrap(), *b"x");
    }

    #[tokio::test]
    async fn the_adapter_refuses_an_unknown_server() {
        utils::tls::ensure_crypto_provider();
        let (cert, key) = utils::pki::self_signed_cert(vec!["db.test".to_owned()]).unwrap();
        let (other, _) = utils::pki::self_signed_cert(vec!["db.test".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der().to_vec()).unwrap();
        let server = server_config(TlsVersions::Tls12And13)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(other).unwrap();
        let client = client_config(TlsVersions::Tls12And13)
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move { drop(acceptor.accept(server_io).await) });
        let mut make = MakeRustlsConnect::new(client);
        let connect =
            <MakeRustlsConnect as MakeTlsConnect<tokio::io::DuplexStream>>::make_tls_connect(
                &mut make, "db.test",
            )
            .unwrap();
        assert!(connect.connect(client_io).await.is_err());
    }
}
