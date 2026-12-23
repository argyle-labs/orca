use std::fmt;
use std::sync::Arc;

use rustls::DigitallySignedStruct;
use rustls::SignatureScheme;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
#[error("certificate pin must be 64 lowercase hex digits")]
pub struct InvalidFingerprint;

impl Fingerprint {
    pub fn parse(s: &str) -> Result<Self, InvalidFingerprint> {
        let b = s.as_bytes();
        if b.len() != 64 || !b.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(InvalidFingerprint);
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = s
                .get(i * 2..i * 2 + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or(InvalidFingerprint)?;
        }
        Ok(Self(out))
    }

    #[must_use]
    pub fn of_der(der: &[u8]) -> Self {
        Self(crate::hash::sha256(der))
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::hash::hex_encode(&self.0))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("server certificate sha256 {seen} does not match pin {pin}")]
pub struct PinMismatch {
    pub seen: Fingerprint,
    pub pin: Fingerprint,
}

impl PinMismatch {
    /// `io::Error::source` skips its wrapped error, so the TLS layer's rustls
    /// error is reached through `get_ref`.
    pub fn find<'a>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a Self> {
        let mut cur = Some(e);
        while let Some(err) = cur {
            if let Some(rustls::Error::InvalidCertificate(rustls::CertificateError::Other(other))) =
                err.downcast_ref::<rustls::Error>()
                && let Some(m) = other.0.downcast_ref::<Self>()
            {
                return Some(m);
            }
            cur = err.downcast_ref::<std::io::Error>().map_or_else(
                || err.source(),
                |io| {
                    io.get_ref()
                        .map(|inner| -> &(dyn std::error::Error + 'static) { inner })
                },
            );
        }
        None
    }
}

/// Accepts the one certificate whose SHA-256 matches the pin, ignoring CA chain
/// and hostname, but still verifies handshake signatures so the peer must hold
/// that certificate's private key.
#[derive(Clone, Copy, Debug)]
pub struct PinVerifier {
    pin: Fingerprint,
    algs: WebPkiSupportedAlgorithms,
}

impl PinVerifier {
    #[must_use]
    pub const fn new(pin: Fingerprint, provider: &CryptoProvider) -> Self {
        Self {
            pin,
            algs: provider.signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let seen = Fingerprint::of_der(end_entity.as_ref());
        if seen == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Other(rustls::OtherError(Arc::new(PinMismatch {
                    seen,
                    pin: self.pin,
                }))),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

pub fn pinned_client_config(pin: Fingerprint) -> Result<rustls::ClientConfig, rustls::Error> {
    let provider = Arc::new(crate::tls::crypto_provider());
    let verifier = Arc::new(PinVerifier::new(pin, &provider));
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

#[cfg(all(test, feature = "pki"))]
mod tests {
    use super::*;

    fn self_signed() -> anyhow::Result<Vec<u8>> {
        Ok(crate::pki::self_signed_cert(vec!["pin.test".into()])?
            .0
            .to_vec())
    }

    fn verify(v: &PinVerifier, der: &[u8]) -> Result<ServerCertVerified, rustls::Error> {
        let name =
            ServerName::try_from("pin.test").map_err(|e| rustls::Error::General(e.to_string()))?;
        v.verify_server_cert(
            &CertificateDer::from(der.to_vec()),
            &[],
            &name,
            &[],
            UnixTime::now(),
        )
    }

    #[test]
    fn parses_lowercase_hex_and_round_trips() {
        let hex = "0123456789abcdef".repeat(4);
        let fp = Fingerprint::parse(&hex).unwrap();
        assert_eq!(fp.to_string(), hex);
    }

    #[test]
    fn rejects_uppercase_wrong_length_and_non_hex() {
        assert!(Fingerprint::parse(&"AB".repeat(32)).is_err());
        assert!(Fingerprint::parse(&"ab".repeat(31)).is_err());
        assert!(Fingerprint::parse(&"ab".repeat(33)).is_err());
        assert!(Fingerprint::parse(&"zz".repeat(32)).is_err());
        assert!(Fingerprint::parse(&"ab:".repeat(21)).is_err());
        assert!(Fingerprint::parse("").is_err());
    }

    #[test]
    fn verifier_accepts_only_the_pinned_certificate() -> anyhow::Result<()> {
        let der = self_signed()?;
        let provider = crate::tls::crypto_provider();
        let v = PinVerifier::new(Fingerprint::of_der(&der), &provider);
        assert!(verify(&v, &der).is_ok());
        let err = verify(&v, &self_signed()?).unwrap_err();
        let found = PinMismatch::find(&err).expect("typed pin mismatch");
        assert_eq!(found.pin, Fingerprint::of_der(&der));
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, err);
        assert!(PinMismatch::find(&wrapped).is_some());
        Ok(())
    }

    #[test]
    fn other_certificate_errors_are_not_pin_mismatches() {
        let err = rustls::Error::InvalidCertificate(rustls::CertificateError::Expired);
        assert!(PinMismatch::find(&err).is_none());
    }

    #[test]
    fn pinned_config_builds() -> anyhow::Result<()> {
        pinned_client_config(Fingerprint::of_der(&self_signed()?))?;
        Ok(())
    }
}
