use ciborium::Value;
use coset::iana::{self, EnumI64};
use coset::{CborSerializable, CoseKeyBuilder};
use p256::ecdsa::signature::Signer;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use sha2::{Digest, Sha256};

use super::store::{self, CeremonyKind, NewCeremony};
use super::verify::{
    self, Assertion, CredentialKey, Expected, PasskeyBackup, PasskeyRefusal, RelyingParty,
};

const UP: u8 = 0x01;
const UV: u8 = 0x04;
const BE: u8 = 0x08;
const BS: u8 = 0x10;
const AT: u8 = 0x40;
const CHALLENGE: &[u8] = b"a thirty-two byte test challenge";
const CRED_ID: &[u8] = b"credential-1";

fn rp() -> RelyingParty {
    RelyingParty {
        id: "orca.example".to_owned(),
        origins: vec!["https://orca.example".to_owned()],
    }
}

enum Soft {
    P256(p256::ecdsa::SigningKey),
    Ed(ed25519_dalek::SigningKey),
    Rsa(rsa::pkcs1v15::SigningKey<Sha256>),
}

impl Soft {
    fn p256() -> Self {
        Self::P256(p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap())
    }

    fn ed() -> Self {
        Self::Ed(ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]))
    }

    fn rsa() -> Self {
        Self::Rsa(rsa::pkcs1v15::SigningKey::new(
            rsa::PrivateKey::from_pkcs1_der(include_bytes!("rs256_test_key.der")).unwrap(),
        ))
    }

    const fn alg(&self) -> iana::Algorithm {
        match self {
            Self::P256(_) => iana::Algorithm::ES256,
            Self::Ed(_) => iana::Algorithm::EdDSA,
            Self::Rsa(_) => iana::Algorithm::RS256,
        }
    }

    fn cose(&self) -> Vec<u8> {
        match self {
            Self::P256(k) => {
                let point = k.verifying_key().to_sec1_point(false);
                let bytes = point.as_bytes();
                CoseKeyBuilder::new_ec2_pub_key(
                    iana::EllipticCurve::P_256,
                    bytes[1..33].to_vec(),
                    bytes[33..].to_vec(),
                )
                .algorithm(iana::Algorithm::ES256)
                .build()
            }
            Self::Ed(k) => CoseKeyBuilder::new_okp_key()
                .param(
                    iana::OkpKeyParameter::Crv.to_i64(),
                    Value::from(iana::EllipticCurve::Ed25519.to_i64()),
                )
                .param(
                    iana::OkpKeyParameter::X.to_i64(),
                    Value::Bytes(k.verifying_key().to_bytes().to_vec()),
                )
                .algorithm(iana::Algorithm::EdDSA)
                .build(),
            Self::Rsa(k) => {
                let public = k.as_ref().to_public_key();
                rsa_cose(&public.n_bytes(), &public.e_bytes()).build()
            }
        }
        .to_vec()
        .unwrap()
    }

    fn sign(&self, auth_data: &[u8], client_data_json: &[u8]) -> Vec<u8> {
        let mut signed = auth_data.to_vec();
        signed.extend_from_slice(Sha256::digest(client_data_json).as_slice());
        match self {
            Self::P256(k) => {
                let sig: p256::ecdsa::Signature = k.sign(&signed);
                sig.to_der().as_bytes().to_vec()
            }
            Self::Ed(k) => k.sign(&signed).to_bytes().to_vec(),
            Self::Rsa(k) => {
                let sig: rsa::pkcs1v15::Signature = k.sign(&signed);
                Box::<[u8]>::from(sig).into_vec()
            }
        }
    }

    fn key(&self) -> CredentialKey {
        CredentialKey::decode(&self.cose()).unwrap()
    }
}

fn rsa_cose(n: &[u8], e: &[u8]) -> CoseKeyBuilder {
    CoseKeyBuilder::new()
        .key_type(iana::KeyType::RSA)
        .param(iana::RsaKeyParameter::N.to_i64(), Value::Bytes(n.to_vec()))
        .param(iana::RsaKeyParameter::E.to_i64(), Value::Bytes(e.to_vec()))
        .algorithm(iana::Algorithm::RS256)
}

fn client_data(ty: &str, challenge: &[u8], origin: &str, cross_origin: bool) -> Vec<u8> {
    format!(
        r#"{{"type":"{ty}","challenge":"{}","origin":"{origin}","crossOrigin":{cross_origin}}}"#,
        utils::encoding::base64url_encode(challenge)
    )
    .into_bytes()
}

fn auth_data(rp_id: &str, flags: u8, count: u32, attested: Option<&[u8]>) -> Vec<u8> {
    let mut out = Sha256::digest(rp_id.as_bytes()).to_vec();
    out.push(flags | attested.map_or(0, |_| AT));
    out.extend_from_slice(&count.to_be_bytes());
    if let Some(cose) = attested {
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&u16::try_from(CRED_ID.len()).unwrap().to_be_bytes());
        out.extend_from_slice(CRED_ID);
        out.extend_from_slice(cose);
    }
    out
}

fn attestation(fmt: &str, statement: Vec<(Value, Value)>, auth_data: &[u8]) -> Vec<u8> {
    let object = Value::Map(vec![
        (Value::from("fmt"), Value::from(fmt)),
        (Value::from("attStmt"), Value::Map(statement)),
        (Value::from("authData"), Value::Bytes(auth_data.to_vec())),
    ]);
    let mut out = Vec::new();
    ciborium::ser::into_writer(&object, &mut out).unwrap();
    out
}

fn expected(rp: &RelyingParty) -> Expected<'_> {
    Expected {
        rp,
        challenge: CHALLENGE,
    }
}

fn create(origin: &str) -> Vec<u8> {
    client_data("webauthn.create", CHALLENGE, origin, false)
}

fn get() -> Vec<u8> {
    client_data("webauthn.get", CHALLENGE, "https://orca.example", false)
}

fn register_none(soft: &Soft) -> Result<verify::PasskeyRegistration, PasskeyRefusal> {
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    verify::register(
        expected(&rp()),
        &create("https://orca.example"),
        &attestation("none", Vec::new(), &data),
    )
}

fn assert_with(
    soft: &Soft,
    stored: u32,
    flags: u8,
    count: u32,
    cdj: &[u8],
) -> Result<verify::Authenticated, PasskeyRefusal> {
    let data = auth_data("orca.example", flags, count, None);
    let sig = soft.sign(&data, cdj);
    verify::assert(
        expected(&rp()),
        &soft.key(),
        verify::SignCounters::local(stored),
        Assertion {
            client_data_json: cdj,
            authenticator_data: &data,
            signature: &sig,
        },
    )
}

#[test]
fn a_p256_and_an_ed25519_passkey_register_then_assert() {
    for soft in [Soft::p256(), Soft::ed(), Soft::rsa()] {
        let registration = register_none(&soft).unwrap();
        assert_eq!(registration.credential.id, CRED_ID);
        let key = CredentialKey::decode(&registration.credential.cose).unwrap();
        let data = auth_data("orca.example", UP | UV | BE | BS, 1, None);
        let cdj = get();
        let sig = soft.sign(&data, &cdj);
        let asserted = verify::assert(
            expected(&rp()),
            &key,
            verify::SignCounters::local(registration.authenticated.sign_count),
            Assertion {
                client_data_json: &cdj,
                authenticator_data: &data,
                signature: &sig,
            },
        )
        .unwrap();
        assert_eq!(asserted.sign_count, 1);
        assert_eq!(asserted.backup, PasskeyBackup::BackedUp);
    }
}

#[test]
fn packed_self_attestation_verifies_with_the_credential_key() {
    for soft in [Soft::p256(), Soft::ed(), Soft::rsa()] {
        let cdj = create("https://orca.example");
        let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
        let statement = |alg: i64, sig: Vec<u8>| {
            vec![
                (Value::from("alg"), Value::from(alg)),
                (Value::from("sig"), Value::Bytes(sig)),
            ]
        };
        let good = statement(soft.alg().to_i64(), soft.sign(&data, &cdj));
        assert!(
            verify::register(expected(&rp()), &cdj, &attestation("packed", good, &data)).is_ok()
        );
        let forged = statement(soft.alg().to_i64(), soft.sign(&data, b"other"));
        assert_eq!(
            verify::register(expected(&rp()), &cdj, &attestation("packed", forged, &data))
                .unwrap_err(),
            PasskeyRefusal::BadSignature
        );
        let wrong_alg = statement(-258, soft.sign(&data, &cdj));
        assert_eq!(
            verify::register(
                expected(&rp()),
                &cdj,
                &attestation("packed", wrong_alg, &data)
            )
            .unwrap_err(),
            PasskeyRefusal::AlgorithmMismatch
        );
        let mut x5c = statement(soft.alg().to_i64(), soft.sign(&data, &cdj));
        x5c.push((
            Value::from("x5c"),
            Value::Array(vec![Value::Bytes(vec![1])]),
        ));
        assert_eq!(
            verify::register(expected(&rp()), &cdj, &attestation("packed", x5c, &data))
                .unwrap_err(),
            PasskeyRefusal::UnsupportedAttestation
        );
    }
}

#[test]
fn other_attestation_formats_are_refused() {
    let soft = Soft::p256();
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    let cdj = create("https://orca.example");
    assert_eq!(
        verify::register(
            expected(&rp()),
            &cdj,
            &attestation("fido-u2f", Vec::new(), &data)
        )
        .unwrap_err(),
        PasskeyRefusal::UnsupportedAttestation
    );
    let filled = vec![(Value::from("alg"), Value::from(-7))];
    assert_eq!(
        verify::register(expected(&rp()), &cdj, &attestation("none", filled, &data)).unwrap_err(),
        PasskeyRefusal::UnsupportedAttestation
    );
}

#[test]
fn client_data_checks_type_challenge_origin_and_cross_origin() {
    let soft = Soft::p256();
    let good = get();
    assert!(assert_with(&soft, 0, UP | UV, 0, &good).is_ok());
    let cases = [
        (
            client_data("webauthn.create", CHALLENGE, "https://orca.example", false),
            PasskeyRefusal::WrongType,
        ),
        (
            client_data(
                "webauthn.get",
                b"another challenge of 32 bytes!!!",
                "https://orca.example",
                false,
            ),
            PasskeyRefusal::WrongChallenge,
        ),
        (
            client_data("webauthn.get", CHALLENGE, "https://evil.example", false),
            PasskeyRefusal::WrongOrigin,
        ),
        (
            client_data("webauthn.get", CHALLENGE, "https://orca.example", true),
            PasskeyRefusal::CrossOrigin,
        ),
        (b"not json".to_vec(), PasskeyRefusal::ClientData),
    ];
    for (cdj, refusal) in cases {
        assert_eq!(
            assert_with(&soft, 0, UP | UV, 0, &cdj).unwrap_err(),
            refusal
        );
    }
    assert_eq!(
        register_none_with_origin(&soft, "https://evil.example").unwrap_err(),
        PasskeyRefusal::WrongOrigin
    );
}

fn register_none_with_origin(
    soft: &Soft,
    origin: &str,
) -> Result<verify::PasskeyRegistration, PasskeyRefusal> {
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    verify::register(
        expected(&rp()),
        &create(origin),
        &attestation("none", Vec::new(), &data),
    )
}

#[test]
fn authenticator_data_checks_rp_id_and_flags() {
    let soft = Soft::ed();
    let cdj = get();
    assert_eq!(
        assert_with(&soft, 0, UV, 0, &cdj).unwrap_err(),
        PasskeyRefusal::UserNotPresent
    );
    assert_eq!(
        assert_with(&soft, 0, UP, 0, &cdj).unwrap_err(),
        PasskeyRefusal::UserNotVerified
    );
    assert_eq!(
        assert_with(&soft, 0, UP | UV | BS, 0, &cdj).unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
    let data = auth_data("evil.example", UP | UV, 0, None);
    let sig = soft.sign(&data, &cdj);
    assert_eq!(
        verify::assert(
            expected(&rp()),
            &soft.key(),
            verify::SignCounters::local(0),
            Assertion {
                client_data_json: &cdj,
                authenticator_data: &data,
                signature: &sig,
            },
        )
        .unwrap_err(),
        PasskeyRefusal::WrongRpId
    );
    assert_eq!(
        verify::authenticator_data(&[0u8; 10], &rp()).unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
}

#[test]
fn a_bad_signature_is_refused_for_both_algorithms() {
    for soft in [Soft::p256(), Soft::ed(), Soft::rsa()] {
        let cdj = get();
        let data = auth_data("orca.example", UP | UV, 0, None);
        let sig = soft.sign(&data, b"something else");
        assert_eq!(
            verify::assert(
                expected(&rp()),
                &soft.key(),
                verify::SignCounters::local(0),
                Assertion {
                    client_data_json: &cdj,
                    authenticator_data: &data,
                    signature: &sig,
                },
            )
            .unwrap_err(),
            PasskeyRefusal::BadSignature
        );
    }
    let other = Soft::Ed(ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]));
    let cdj = get();
    let data = auth_data("orca.example", UP | UV, 0, None);
    let sig = other.sign(&data, &cdj);
    assert_eq!(
        verify::assert(
            expected(&rp()),
            &Soft::ed().key(),
            verify::SignCounters::local(0),
            Assertion {
                client_data_json: &cdj,
                authenticator_data: &data,
                signature: &sig,
            },
        )
        .unwrap_err(),
        PasskeyRefusal::BadSignature
    );
}

#[test]
fn the_sign_count_must_grow_unless_both_are_zero() {
    assert!(verify::sign_count(verify::SignCounters::local(0), 0).is_ok());
    assert!(verify::sign_count(verify::SignCounters::local(0), 1).is_ok());
    assert!(verify::sign_count(verify::SignCounters::local(4), 5).is_ok());
    assert_eq!(
        verify::sign_count(verify::SignCounters::local(5), 5),
        Err(PasskeyRefusal::CounterRollback)
    );
    assert_eq!(
        verify::sign_count(verify::SignCounters::local(5), 2),
        Err(PasskeyRefusal::CounterRollback)
    );
    assert_eq!(
        verify::sign_count(verify::SignCounters::local(5), 0),
        Err(PasskeyRefusal::CounterRollback)
    );
}

#[test]
fn a_count_a_peer_raised_is_not_a_clone_while_the_authenticator_beats_the_local_count() {
    let raised = verify::SignCounters {
        stored: 1005,
        verified_here: 5,
    };
    assert!(verify::sign_count(raised, 6).is_ok());
    assert_eq!(
        verify::sign_count(raised, 5),
        Err(PasskeyRefusal::CounterRollback)
    );
}

#[test]
fn a_replayed_assertion_is_refused_by_its_counter() {
    let soft = Soft::p256();
    let cdj = get();
    let first = assert_with(&soft, 0, UP | UV, 7, &cdj).unwrap();
    assert_eq!(
        assert_with(&soft, first.sign_count, UP | UV, 7, &cdj).unwrap_err(),
        PasskeyRefusal::CounterRollback
    );
}

#[test]
fn an_rsa_key_under_2048_bits_is_refused() {
    let short = rsa_cose(&[0xC1; 128], &[1, 0, 1]).build().to_vec().unwrap();
    assert_eq!(
        CredentialKey::decode(&short).unwrap_err(),
        PasskeyRefusal::UnsupportedKey
    );
}

fn register_raw(data: &[u8]) -> Result<verify::PasskeyRegistration, PasskeyRefusal> {
    verify::register(
        expected(&rp()),
        &create("https://orca.example"),
        &attestation("none", Vec::new(), data),
    )
}

#[test]
fn trailing_bytes_after_the_authenticator_data_are_refused() {
    let soft = Soft::p256();
    let mut attested = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    attested.push(0);
    assert_eq!(
        register_raw(&attested).unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
    let mut bare = auth_data("orca.example", UP | UV, 0, None);
    bare.push(0);
    assert_eq!(
        verify::authenticator_data(&bare, &rp()).unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
}

#[test]
fn a_credential_id_over_1023_bytes_is_refused() {
    let soft = Soft::p256();
    let mut data = auth_data("orca.example", UP | UV | AT, 0, None);
    data.extend_from_slice(&[0u8; 16]);
    data.extend_from_slice(&1024u16.to_be_bytes());
    data.extend_from_slice(&[7u8; 1024]);
    data.extend_from_slice(&soft.cose());
    assert_eq!(
        register_raw(&data).unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
}

#[test]
fn attested_credential_data_on_an_assertion_is_refused() {
    let soft = Soft::p256();
    let cdj = get();
    let data = auth_data("orca.example", UP | UV, 1, Some(&soft.cose()));
    let sig = soft.sign(&data, &cdj);
    assert_eq!(
        verify::assert(
            expected(&rp()),
            &soft.key(),
            verify::SignCounters::local(0),
            Assertion {
                client_data_json: &cdj,
                authenticator_data: &data,
                signature: &sig,
            },
        )
        .unwrap_err(),
        PasskeyRefusal::AuthenticatorData
    );
}

#[test]
fn a_duplicate_cbor_key_is_refused() {
    let soft = Soft::p256();
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    let object = Value::Map(vec![
        (Value::from("fmt"), Value::from("none")),
        (Value::from("fmt"), Value::from("none")),
        (Value::from("attStmt"), Value::Map(Vec::new())),
        (Value::from("authData"), Value::Bytes(data)),
    ]);
    let mut encoded = Vec::new();
    ciborium::ser::into_writer(&object, &mut encoded).unwrap();
    assert_eq!(
        verify::register(expected(&rp()), &create("https://orca.example"), &encoded).unwrap_err(),
        PasskeyRefusal::AttestationObject
    );
}

#[test]
fn trailing_cbor_bytes_are_refused() {
    let soft = Soft::p256();
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    let mut object = attestation("none", Vec::new(), &data);
    object.push(0);
    assert_eq!(
        verify::register(expected(&rp()), &create("https://orca.example"), &object).unwrap_err(),
        PasskeyRefusal::AttestationObject
    );
}

#[test]
fn oversized_inputs_are_refused() {
    let soft = Soft::p256();
    let data = auth_data("orca.example", UP | UV, 0, Some(&soft.cose()));
    let statement = vec![(Value::from("pad"), Value::Bytes(vec![0; 16 * 1024]))];
    assert_eq!(
        verify::register(
            expected(&rp()),
            &create("https://orca.example"),
            &attestation("packed", statement, &data)
        )
        .unwrap_err(),
        PasskeyRefusal::AttestationObject
    );
    let mut huge = get();
    huge.truncate(huge.len() - 1);
    huge.extend_from_slice(format!(r#","pad":"{}"}}"#, "x".repeat(4 * 1024)).as_bytes());
    assert_eq!(
        assert_with(&soft, 0, UP | UV, 0, &huge).unwrap_err(),
        PasskeyRefusal::ClientData
    );
}

#[test]
fn an_unsupported_key_is_refused() {
    let rsa = CoseKeyBuilder::new_okp_key()
        .algorithm(iana::Algorithm::RS256)
        .build()
        .to_vec()
        .unwrap();
    assert_eq!(
        CredentialKey::decode(&rsa).unwrap_err(),
        PasskeyRefusal::UnsupportedKey
    );
}

#[test]
fn the_host_fallback_is_only_for_a_loopback_client_on_a_loopback_host() {
    let local = super::resolve(
        None,
        None,
        Some(super::ServedHost {
            host: "localhost:3000",
            tls: false,
            loopback_client: true,
        }),
    )
    .unwrap();
    assert_eq!(local.id, "localhost");
    assert_eq!(local.origins, ["http://localhost:3000"]);
    assert!(
        super::resolve(
            None,
            None,
            Some(super::ServedHost {
                host: "orca.example:8443",
                tls: true,
                loopback_client: false
            })
        )
        .is_err()
    );
    assert!(
        super::resolve(
            None,
            None,
            Some(super::ServedHost {
                host: "orca.example",
                tls: true,
                loopback_client: true
            })
        )
        .is_err()
    );
    assert!(
        super::resolve(
            None,
            None,
            Some(super::ServedHost {
                host: "localhost:3000",
                tls: false,
                loopback_client: false
            })
        )
        .is_err()
    );
    assert!(
        super::resolve(
            Some("orca.example".into()),
            None,
            Some(super::ServedHost {
                host: "orca.example",
                tls: true,
                loopback_client: false
            })
        )
        .is_err()
    );
    assert!(super::resolve(None, None, None).is_err());
}

#[test]
fn configured_origins_must_be_secure_and_under_the_rp_id() {
    let set = super::resolve(
        Some("example.com".into()),
        Some("https://orca.example.com, https://example.com".into()),
        None,
    )
    .unwrap();
    assert_eq!(set.origins.len(), 2);
    assert!(
        super::resolve(
            Some("example.com".into()),
            Some("http://orca.example.com".into()),
            None
        )
        .is_err()
    );
    assert!(
        super::resolve(
            Some("example.com".into()),
            Some("https://evil.test".into()),
            None
        )
        .is_err()
    );
    assert!(
        super::resolve(
            Some("127.0.0.1".into()),
            Some("http://127.0.0.1:8080".into()),
            None
        )
        .is_ok()
    );
}

#[test]
fn a_public_suffix_rp_id_is_refused() {
    for suffix in ["com", "co.uk", "github.io"] {
        assert!(
            super::resolve(
                Some(suffix.into()),
                Some(format!("https://orca.{suffix}")),
                None
            )
            .is_err(),
            "{suffix}"
        );
    }
}

#[test]
fn a_flood_of_begins_is_throttled() {
    let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
        std::path::Path::new("/tmp"),
    )));
    let sign_in_begins = (0..=super::SIGN_IN_BEGIN_CAP)
        .filter(|_| super::begin_counted("", "flood-signin", &ctx).is_ok())
        .count();
    assert_eq!(sign_in_begins, super::SIGN_IN_BEGIN_CAP);
    let users = (0..super::CLIENT_BEGIN_CAP)
        .filter(|i| super::begin_counted("flood-user", &format!("flood-{i}"), &ctx).is_ok())
        .count();
    assert_eq!(users, super::USER_BEGIN_CAP);
    let clients = (0..=super::CLIENT_BEGIN_CAP)
        .filter(|i| super::begin_counted(&format!("u{i}"), "flood-client", &ctx).is_ok())
        .count();
    assert_eq!(clients, super::CLIENT_BEGIN_CAP);
}

const OWNER: &str = "u1";

fn stored(sign_count: i64) -> store::StoredPasskey {
    store::StoredPasskey {
        id: utils::encoding::base64url_encode(CRED_ID),
        user_id: OWNER.into(),
        user_handle: utils::encoding::base64url_encode(OWNER.as_bytes()),
        name: "laptop".into(),
        public_key: utils::encoding::base64url_encode(&Soft::p256().cose()),
        sign_count,
        backup: PasskeyBackup::Ineligible,
        aaguid: String::new(),
        rp_id: "orca.example".into(),
        suspect: false,
        created_at: "t0".into(),
        last_used_at: None,
        updated_at: "t0".into(),
        sealed_by: String::new(),
        sealed_at: String::new(),
        seal: String::new(),
    }
}

fn assertion(raw_id: &[u8], count: u32) -> (String, super::PasskeyCredential) {
    let ceremony = store::open(NewCeremony {
        kind: CeremonyKind::Assert,
        user_id: OWNER,
        challenge: &utils::encoding::base64url_encode(CHALLENGE),
        rp: &rp(),
        name: "",
    })
    .unwrap();
    let cdj = get();
    let data = auth_data("orca.example", UP | UV, count, None);
    let sig = Soft::p256().sign(&data, &cdj);
    let encode = |b: &[u8]| utils::encoding::base64url_encode(b);
    let credential = super::PasskeyCredential {
        raw_id: encode(raw_id),
        response: super::PasskeyResponse {
            client_data_json: encode(&cdj),
            attestation_object: None,
            authenticator_data: Some(encode(&data)),
            signature: Some(encode(&sig)),
            user_handle: Some(encode(OWNER.as_bytes())),
        },
    };
    (ceremony, credential)
}

fn finish(raw_id: &[u8], count: u32) -> anyhow::Result<store::StoredPasskey> {
    let (ceremony, credential) = assertion(raw_id, count);
    super::finish_assertion(
        CeremonyKind::Assert,
        OWNER,
        Some(&ceremony),
        Some(&credential),
    )
}

struct FixedSealer;

impl store::RowSealer for FixedSealer {
    fn member(&self) -> anyhow::Result<String> {
        Ok("member-a".to_owned())
    }

    fn seal(&self, _message: &[u8]) -> anyhow::Result<String> {
        Ok("sealed".to_owned())
    }
}

async fn with_db(test: impl Future<Output = ()>) {
    store::install_sealer(Box::new(FixedSealer));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, test).await;
}

#[tokio::test]
async fn every_assertion_failure_is_the_same_refusal() {
    with_db(async {
        let mut other_rp = stored(0);
        other_rp.rp_id = "other.example".into();
        store::insert(other_rp.clone()).unwrap();
        let mismatch = finish(CRED_ID, 1).unwrap_err().to_string();
        let unknown = finish(b"never-registered", 1).unwrap_err().to_string();
        assert_eq!(mismatch, unknown);
        assert_eq!(unknown, super::refusal().to_string());
        let untouched = store::get(&other_rp.id).unwrap().unwrap();
        assert_eq!(untouched.sign_count, 0);
        assert!(untouched.last_used_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_counter_that_does_not_grow_marks_the_passkey_suspect_until_confirmed() {
    with_db(async {
        store::insert(stored(5)).unwrap();
        assert!(finish(CRED_ID, 5).is_err());
        let id = utils::encoding::base64url_encode(CRED_ID);
        assert!(store::get(&id).unwrap().unwrap().suspect);
        assert!(finish(CRED_ID, 6).is_err());
        assert!(super::reconfirm(Some(&id), "u2").is_err());
        assert!(!super::reconfirm(Some(&id), OWNER).unwrap().suspect);
        assert_eq!(finish(CRED_ID, 6).unwrap().sign_count, 6);
    })
    .await;
}

fn member_pki() -> std::path::PathBuf {
    static PKI: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    PKI.get_or_init(|| {
        let pki = contract::config::paths::pki_dir().unwrap();
        if !pki::mesh_server_cert_path(&pki).exists() {
            pki::init_mesh_ca(&pki, "member-a").unwrap();
        }
        pki
    })
    .clone()
}

fn other_member_pki(member: &str) -> tempfile::TempDir {
    let shared = member_pki();
    let other = tempfile::tempdir().unwrap();
    for path in [pki::mesh_ca_cert_path, pki::mesh_ca_key_path] {
        let to = path(other.path());
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(path(&shared), to).unwrap();
    }
    std::fs::create_dir_all(pki::mesh_server_cert_path(other.path()).parent().unwrap()).unwrap();
    pki::reissue_mesh_server_cert(other.path(), member).unwrap();
    let now = utils::time::now_millis_since_epoch();
    let ca_cert_pem = pki::read_pki_file(pki::mesh_ca_cert_path(&shared)).unwrap();
    db::pool::Db::process()
        .write(|c| {
            c.execute(
                "INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at) VALUES (?1, ?1, ?2, ?3, ?3)",
                rusqlite::params![member, ca_cert_pem, now],
            )?;
            Ok(())
        })
        .unwrap();
    other
}

async fn in_db<F: Future<Output = ()>>(test: impl FnOnce() -> F) {
    member_pki();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, test()).await;
}

fn new_user(username: &str) -> String {
    let id = utils::id::new();
    add_user(&id, username);
    id
}

fn add_user(id: &str, username: &str) {
    let now = utils::time::now_rfc3339();
    db::pool::Db::process()
        .write(|c| {
            identities::users::insert(
                c,
                &identities::users::NewUser {
                    id,
                    username,
                    password_hash: identities::users::NO_LOCAL_PASSWORD,
                    role: "member",
                    now: &now,
                },
            )
        })
        .unwrap();
}

fn at(ago_ms: i64) -> String {
    utils::time::Timestamp::from_unix_millis(utils::time::now_millis_since_epoch() - ago_ms)
        .unwrap()
        .to_rfc3339()
}

fn passkey(id: &str, user_id: &str) -> store::StoredPasskey {
    let now = at(0);
    store::StoredPasskey {
        id: id.into(),
        user_id: user_id.into(),
        user_handle: utils::encoding::base64url_encode(b"handle"),
        rp_id: "orca.example".into(),
        name: "laptop".into(),
        public_key: utils::encoding::base64url_encode(&Soft::p256().cose()),
        sign_count: 0,
        backup: PasskeyBackup::Ineligible,
        suspect: false,
        aaguid: String::new(),
        created_at: now.clone(),
        last_used_at: None,
        updated_at: now,
        sealed_by: String::new(),
        sealed_at: String::new(),
        seal: String::new(),
    }
}

fn sealed(row: store::StoredPasskey, ago_ms: i64) -> store::StoredPasskey {
    store::sealed_by(&store::PkiSealer(Some(member_pki())), row, at(ago_ms)).unwrap()
}

fn peer_runs(version: &str) {
    db::pool::Db::process()
        .write(|c| {
            c.execute(
                "INSERT OR IGNORE INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at)
                 VALUES ('member-b', 'member-b', '', 0, 0)",
                [],
            )?;
            db::replicate::note_peer_version(c, "member-b", version)
        })
        .unwrap();
}

fn replicate(rows: &[store::StoredPasskey]) {
    peer_runs("0.2.28");
    replicate_from_any_version(rows);
}

fn replicate_from_any_version(rows: &[store::StoredPasskey]) {
    let bundle = std::iter::once((
        "user_passkeys".to_owned(),
        serde_json::to_value(rows).unwrap(),
    ))
    .collect();
    db::replicate_engine::merge_into_local("member-b", bundle).unwrap();
}

#[tokio::test]
async fn a_ceremony_is_taken_once_by_the_user_who_began_it() {
    in_db(|| async {
        let rp = rp();
        let begin = |user_id: &'static str| {
            store::open(NewCeremony {
                kind: CeremonyKind::Assert,
                user_id,
                challenge: "c",
                rp: &rp,
                name: "",
            })
            .unwrap()
        };
        let id = begin("u1");
        let taken = store::take(&id, CeremonyKind::Assert, "u1").unwrap();
        assert_eq!(taken.relying_party(), rp);
        assert!(store::take(&id, CeremonyKind::Assert, "u1").is_err());
        let other = begin("u1");
        assert!(store::take(&other, CeremonyKind::Assert, "u2").is_err());
        assert!(store::take(&other, CeremonyKind::Assert, "u1").is_ok());
        let kind = begin("u1");
        assert!(store::take(&kind, CeremonyKind::Register, "u1").is_err());
        assert!(store::take(&kind, CeremonyKind::Assert, "u1").is_ok());
    })
    .await;
}

#[tokio::test]
async fn a_finish_on_another_member_is_refused_and_leaves_the_ceremony_open() {
    in_db(|| async {
        let rp = rp();
        let id = store::open_as(
            "member-a",
            NewCeremony {
                kind: CeremonyKind::SignIn,
                user_id: "",
                challenge: "c",
                rp: &rp,
                name: "",
            },
        )
        .unwrap();
        assert!(id.starts_with("member-a."));
        let refused = store::take_as("member-b", &id, CeremonyKind::SignIn, "").unwrap_err();
        assert!(format!("{refused:#}").contains("member-a"));
        assert!(store::take_as("member-a", &id, CeremonyKind::SignIn, "").is_ok());
        assert!(store::take_as("member-a", &id, CeremonyKind::SignIn, "").is_err());
    })
    .await;
}

#[tokio::test]
async fn passkeys_are_stored_per_user_with_unique_ids() {
    in_db(|| async {
        let u1 = new_user("alice");
        let u2 = new_user("bob");
        let row = store::insert(passkey("cred", &u1)).unwrap();
        assert!(store::insert(passkey("cred", &u2)).is_err());
        assert_eq!(store::of_user(&u1).unwrap(), std::slice::from_ref(&row));
        assert!(store::of_user(&u2).unwrap().is_empty());
        assert!(store::delete("cred").unwrap());
        assert!(store::get("cred").unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn users_get_random_handles() {
    in_db(|| async {
        let u1 = new_user("alice");
        let u2 = new_user("bob");
        let h1 = store::user_handle(&u1).unwrap();
        let h2 = store::user_handle(&u2).unwrap();
        assert_eq!(h1.len(), 32);
        assert_ne!(h1, h2);
        assert_ne!(h1, u1.as_bytes());
    })
    .await;
}

#[tokio::test]
async fn deleting_a_user_cascades_to_their_credentials() {
    in_db(|| async {
        let user = new_user("alice");
        store::insert(passkey("cred", &user)).unwrap();
        db::pool::Db::process()
            .write(|c| {
                db::settings::secret_set(c, &crate::second_factor::active_key(&user), "s")?;
                db::user_two_factor::put(
                    c,
                    &user,
                    &contract::step_up::UserTwoFactor {
                        enrolled: true,
                        ..Default::default()
                    },
                )?;
                identities::users::delete_by_id(c, &user)
            })
            .unwrap();
        assert!(store::get("cred").unwrap().is_none());
        let (secret, factor) = db::pool::Db::process()
            .read(|c| {
                Ok((
                    db::settings::secret_get(c, &crate::second_factor::active_key(&user))?,
                    db::user_two_factor::get(c, &user)?,
                ))
            })
            .unwrap();
        assert!(secret.is_none());
        assert!(!factor.enrolled);
    })
    .await;
}

#[tokio::test]
async fn passkeys_neither_flow_to_nor_from_a_peer_below_0_2_28() {
    in_db(|| async {
        let user = new_user("alice");
        peer_runs("0.2.25");
        let row = sealed(passkey("cred", &user), 0);
        replicate_from_any_version(std::slice::from_ref(&row));
        assert!(store::get("cred").unwrap().is_none());
        store::insert(passkey("mine", &user)).unwrap();
        let sent = db::pool::Db::process()
            .read(|c| db::replicate_engine::export_for(c, "member-b"))
            .unwrap();
        assert!(!sent.contains_key("user_passkeys"));
        peer_runs("0.2.28");
        replicate_from_any_version(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap(), Some(row));
    })
    .await;
}

#[tokio::test]
async fn a_sealed_passkey_replicates() {
    in_db(|| async {
        let user = new_user("alice");
        let row = sealed(passkey("cred", &user), 0);
        replicate(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap(), Some(row));
    })
    .await;
}

#[tokio::test]
async fn forged_unsigned_and_foreign_passkeys_are_refused() {
    in_db(|| async {
        let user = new_user("alice");
        let mut forged = sealed(passkey("forged", &user), 0);
        forged.public_key = utils::encoding::base64url_encode(&Soft::ed().cose());
        let unsigned = passkey("unsigned", &user);
        let foreign_pki = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(foreign_pki.path(), "member-z").unwrap();
        let foreign = store::sealed_by(
            &store::PkiSealer(Some(foreign_pki.path().to_path_buf())),
            passkey("foreign", &user),
            at(0),
        )
        .unwrap();
        let stranger = sealed(passkey("stranger", "no-such-user"), 0);
        replicate(&[forged, unsigned, foreign, stranger]);
        for id in ["forged", "unsigned", "foreign", "stranger"] {
            assert!(store::get(id).unwrap().is_none(), "{id} was accepted");
        }
    })
    .await;
}

#[tokio::test]
async fn an_immutable_field_change_is_refused() {
    in_db(|| async {
        let user = new_user("alice");
        let original = sealed(passkey("cred", &user), 1_000);
        replicate(std::slice::from_ref(&original));
        let mut rewritten = original.clone();
        rewritten.public_key = utils::encoding::base64url_encode(&Soft::ed().cose());
        rewritten.updated_at = at(0);
        let mut rehandled = original.clone();
        rehandled.user_handle = utils::encoding::base64url_encode(b"another");
        rehandled.updated_at = at(0);
        replicate(&[sealed(rewritten, 0), sealed(rehandled, 0)]);
        assert_eq!(store::get("cred").unwrap(), Some(original));
    })
    .await;
}

fn rejected(reason: &str) -> u64 {
    orca::replicate_table::rejection_counts()
        .get(&(
            "member-b".to_owned(),
            "user_passkeys".to_owned(),
            reason.to_owned(),
        ))
        .copied()
        .unwrap_or_default()
}

const IMMUTABLE_CHANGE: &str = "peer change to immutable fields refused";
const FOREIGN_RESEAL: &str = "re-seal by a member other than the original sealer refused";

#[tokio::test]
async fn a_backdated_conflicting_passkey_is_refused() {
    in_db(|| async {
        let alice = new_user("alice");
        let original = sealed(passkey("cred", &alice), 1_000);
        replicate(std::slice::from_ref(&original));
        let mut forged = passkey("cred", &alice);
        forged.public_key = utils::encoding::base64url_encode(&Soft::ed().cose());
        forged.updated_at = at(0);
        let before = rejected(IMMUTABLE_CHANGE);
        replicate(&[sealed(forged, 60_000)]);
        assert_eq!(rejected(IMMUTABLE_CHANGE), before + 1);
        assert_eq!(store::get("cred").unwrap(), Some(original));
    })
    .await;
}

fn resealed_by_other(
    original: &store::StoredPasskey,
    other: &tempfile::TempDir,
    suspect: bool,
) -> store::StoredPasskey {
    let mut resealed = original.clone();
    resealed.suspect = suspect;
    resealed.updated_at = at(0);
    store::sealed_by(
        &store::PkiSealer(Some(other.path().to_owned())),
        resealed,
        at(0),
    )
    .unwrap()
}

#[tokio::test]
async fn a_re_seal_by_a_different_member_is_refused_unless_it_only_raises_suspect() {
    in_db(|| async {
        let alice = new_user("alice");
        let mut original = passkey("cred", &alice);
        original.updated_at = at(60_000);
        let original = sealed(original, 60_000);
        replicate(std::slice::from_ref(&original));
        let other = other_member_pki("member-z");
        let before = rejected(FOREIGN_RESEAL);
        replicate(&[resealed_by_other(&original, &other, false)]);
        assert_eq!(rejected(FOREIGN_RESEAL), before + 1);
        assert_eq!(store::get("cred").unwrap(), Some(original.clone()));
        let flagged = resealed_by_other(&original, &other, true);
        replicate(std::slice::from_ref(&flagged));
        assert_eq!(rejected(FOREIGN_RESEAL), before + 1);
        assert!(store::get("cred").unwrap().unwrap().suspect);
        let cleared = resealed_by_other(&flagged, &other_member_pki("member-y"), false);
        replicate(&[cleared]);
        assert_eq!(rejected(FOREIGN_RESEAL), before + 2);
        assert!(store::get("cred").unwrap().unwrap().suspect);
    })
    .await;
}

#[tokio::test]
async fn an_oversized_sign_count_is_refused() {
    in_db(|| async {
        let user = new_user("alice");
        let mut row = sealed(passkey("cred", &user), 0);
        row.sign_count = 5;
        row.updated_at = at(2_000);
        replicate(std::slice::from_ref(&row));
        row.sign_count = i64::MAX;
        row.updated_at = at(1_000);
        replicate(std::slice::from_ref(&row));
        row.sign_count = 5 + 1_000_001;
        row.updated_at = at(500);
        replicate(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap().unwrap().sign_count, 5);
    })
    .await;
}

#[tokio::test]
async fn the_sign_count_merges_as_max() {
    in_db(|| async {
        let user = new_user("alice");
        let mut row = sealed(passkey("cred", &user), 0);
        row.sign_count = 5;
        row.updated_at = at(2_000);
        replicate(std::slice::from_ref(&row));
        row.sign_count = 3;
        row.updated_at = at(1_000);
        replicate(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap().unwrap().sign_count, 5);
        row.sign_count = 9;
        row.last_used_at = Some(at(500));
        row.updated_at = at(500);
        replicate(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap().unwrap().sign_count, 9);
    })
    .await;
}

#[tokio::test]
async fn repeated_peer_bumps_cannot_outrun_the_per_merge_bound() {
    in_db(|| async {
        let user = new_user("alice");
        let mut row = sealed(passkey("cred", &user), 0);
        row.sign_count = 5;
        row.last_used_at = Some(at(100_000));
        row.updated_at = at(100_000);
        replicate(std::slice::from_ref(&row));
        row.sign_count = 6;
        row.updated_at = at(95_000);
        replicate(std::slice::from_ref(&row));
        assert_eq!(store::get("cred").unwrap().unwrap().sign_count, 5);
        for merge in 1..=5 {
            row.sign_count += 1_001;
            row.last_used_at = Some(at(90_000 - merge * 1_000));
            row.updated_at = at(90_000 - merge * 1_000);
            replicate(std::slice::from_ref(&row));
            row.sign_count = store::get("cred").unwrap().unwrap().sign_count + 1_000;
            replicate(std::slice::from_ref(&row));
        }
        assert_eq!(
            store::get("cred").unwrap().unwrap().sign_count,
            5 + 5 * 1_000
        );
    })
    .await;
}

async fn in_fresh_db<T, F: Future<Output = T>>(test: impl FnOnce() -> F) -> T {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, test()).await
}

fn delete_op(
    sealed_by: &str,
    seal: &str,
) -> std::collections::BTreeMap<String, utils::json::JsonRpcValue> {
    std::iter::once((
        "replication_ops".to_owned(),
        serde_json::json!([{
            "op_id": utils::id::new(),
            "entity": "user_passkeys",
            "key_col": "id",
            "key_val": "cred",
            "op": "delete",
            "origin": "b",
            "stamp_ms": utils::time::now_millis_since_epoch(),
            "sealed_by": sealed_by,
            "seal": seal,
        }]),
    ))
    .collect()
}

fn apply_deletes() {
    db::pool::Db::process()
        .write(db::replication_ops::apply_pending_deletes)
        .unwrap();
}

#[tokio::test]
async fn only_a_sealed_delete_removes_a_replicated_passkey() {
    member_pki();
    let user = utils::id::new();
    let row = sealed(passkey("cred", &user), 0);
    let sealed_ops = in_fresh_db(|| async {
        add_user(&user, "alice");
        replicate(std::slice::from_ref(&row));
        assert!(store::delete("cred").unwrap());
        db::pool::Db::process()
            .read(db::replicate::export_all)
            .unwrap()
            .into_iter()
            .filter(|(name, _)| name == "replication_ops")
            .collect::<std::collections::BTreeMap<_, _>>()
    })
    .await;
    in_fresh_db(|| async {
        add_user(&user, "alice");
        replicate(std::slice::from_ref(&row));
        for (by, seal) in [("", ""), ("member-a", "{}")] {
            db::replicate_engine::merge_into_local("member-b", delete_op(by, seal)).unwrap();
            apply_deletes();
            assert!(
                store::get("cred").unwrap().is_some(),
                "an unsealed delete by {by:?} landed"
            );
        }
        db::replicate_engine::merge_into_local("member-b", sealed_ops).unwrap();
        apply_deletes();
        assert!(store::get("cred").unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn only_the_registering_member_may_flag_a_passkey_and_a_peer_cannot_clear_it() {
    in_db(|| async {
        let user = new_user("alice");
        let row = store::insert(passkey("cred", &user)).unwrap();
        let flagged = store::mark_suspect("cred").unwrap();
        assert!(flagged.suspect);
        let mut cleared = row;
        cleared.suspect = false;
        cleared.name = "renamed".into();
        cleared.updated_at = at(-1_000);
        replicate(&[cleared]);
        let got = store::get("cred").unwrap().unwrap();
        assert!(got.suspect);
        assert_eq!(got.seal, flagged.seal);
        assert_eq!(got.name, "renamed");

        let foreign_pki = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(foreign_pki.path(), "member-z").unwrap();
        let mut theirs = passkey("theirs", &user);
        theirs.sealed_by = "member-z".into();
        db::pool::Db::process()
            .write(|c| {
                c.execute(
                    "INSERT INTO user_passkeys (id, user_id, user_handle, rp_id, name, public_key, aaguid, created_at, updated_at, sealed_by, sealed_at, seal)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?8, '')",
                    rusqlite::params![theirs.id, theirs.user_id, theirs.user_handle, theirs.rp_id, theirs.name, theirs.public_key, theirs.aaguid, theirs.created_at, theirs.sealed_by],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(store::mark_suspect("theirs").is_err());
    })
    .await;
}

#[tokio::test]
async fn a_first_passkey_needs_only_step_up_and_a_later_one_a_second_factor() {
    in_db(|| async {
        let user = new_user("alice");
        let ctx =
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        assert!(super::second_factor_once_enrolled(&user, &ctx).is_ok());
        store::insert(passkey("cred", &user)).unwrap();
        super::set_enrolled(&user).unwrap();
        assert!(super::second_factor_once_enrolled(&user, &ctx).is_err());
        let mut verified = ctx;
        verified.set_second_factor(true);
        assert!(super::second_factor_once_enrolled(&user, &verified).is_ok());
    })
    .await;
}

#[test]
fn passkey_finishes_route_to_the_member_that_began_them() {
    let args = serde_json::json!({ "ceremony": "member-a.c1" });
    for tool in ["users.passkeys.create", "sessions.create"] {
        let route = tool_registry::ownership::member_route(tool).unwrap();
        assert_eq!((route.member_of)(&args).as_deref(), Some("member-a"));
        assert_eq!((route.member_of)(&serde_json::json!({})), None);
    }
}
