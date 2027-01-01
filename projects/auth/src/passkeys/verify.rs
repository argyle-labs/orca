use ciborium::Value;
use coset::iana::{self, EnumI64};
use coset::{CborSerializable, CoseKey, Label, RegisteredLabel, RegisteredLabelWithPrivate};
use p256::ecdsa::signature::Verifier;
use passkey_types::ctap2::{AuthenticatorData, Flags};
use passkey_types::webauthn::{ClientDataType, CollectedClientData};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const MAX_CLIENT_DATA_JSON: usize = 4 * 1024;
const MAX_ATTESTATION_OBJECT: usize = 16 * 1024;
const MAX_CREDENTIAL_ID: usize = 1023;
const MIN_RSA_MODULUS_BITS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasskeyRefusal {
    ClientData,
    WrongType,
    WrongChallenge,
    WrongOrigin,
    CrossOrigin,
    AuthenticatorData,
    WrongRpId,
    UserNotPresent,
    UserNotVerified,
    NoCredential,
    UnsupportedKey,
    AttestationObject,
    UnsupportedAttestation,
    AlgorithmMismatch,
    BadSignature,
    CounterRollback,
}

impl std::fmt::Display for PasskeyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ClientData => "the client data is not WebAuthn client data",
            Self::WrongType => "the client data is for another ceremony",
            Self::WrongChallenge => "the challenge does not match",
            Self::WrongOrigin => "the origin is not allowed",
            Self::CrossOrigin => "a cross-origin ceremony is refused",
            Self::AuthenticatorData => "the authenticator data is malformed",
            Self::WrongRpId => "the authenticator signed for another relying party",
            Self::UserNotPresent => "the user was not present",
            Self::UserNotVerified => "the user was not verified",
            Self::NoCredential => "the authenticator returned no credential",
            Self::UnsupportedKey => "the credential key is not ES256, EdDSA or RS256",
            Self::AttestationObject => "the attestation object is malformed",
            Self::UnsupportedAttestation => {
                "only `none` and `packed` self-attestation are accepted"
            }
            Self::AlgorithmMismatch => "the attestation algorithm is not the credential's",
            Self::BadSignature => "the signature does not verify",
            Self::CounterRollback => "the signature counter went backwards",
        })
    }
}

impl std::error::Error for PasskeyRefusal {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    pub id: String,
    pub origins: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    pub rp: &'a RelyingParty,
    pub challenge: &'a [u8],
}

#[derive(Debug, Clone)]
pub enum CredentialKey {
    Es256(p256::ecdsa::VerifyingKey),
    EdDsa(ed25519_dalek::VerifyingKey),
    Rs256(rsa::pkcs1v15::VerifyingKey<Sha256>),
}

fn param(key: &CoseKey, label: i64) -> Option<&Value> {
    key.params
        .iter()
        .find(|(l, _)| *l == Label::Int(label))
        .map(|(_, v)| v)
}

fn curve_is(key: &CoseKey, label: i64, curve: iana::EllipticCurve) -> bool {
    param(key, label)
        .and_then(Value::as_integer)
        .and_then(|c| i64::try_from(c).ok())
        == Some(curve.to_i64())
}

fn coordinate(key: &CoseKey, label: i64) -> Result<&[u8], PasskeyRefusal> {
    param(key, label)
        .and_then(Value::as_bytes)
        .map(Vec::as_slice)
        .filter(|b| b.len() == 32)
        .ok_or(PasskeyRefusal::UnsupportedKey)
}

fn rsa_part(key: &CoseKey, label: iana::RsaKeyParameter) -> Result<rsa::BoxedUint, PasskeyRefusal> {
    param(key, label.to_i64())
        .and_then(Value::as_bytes)
        .map(|b| rsa::BoxedUint::from_be_slice_vartime(b))
        .ok_or(PasskeyRefusal::UnsupportedKey)
}

impl CredentialKey {
    pub fn from_cose(key: &CoseKey) -> Result<Self, PasskeyRefusal> {
        match (&key.kty, &key.alg) {
            (
                RegisteredLabel::Assigned(iana::KeyType::EC2),
                Some(RegisteredLabelWithPrivate::Assigned(iana::Algorithm::ES256)),
            ) if curve_is(
                key,
                iana::Ec2KeyParameter::Crv.to_i64(),
                iana::EllipticCurve::P_256,
            ) =>
            {
                let mut point = vec![0x04];
                point.extend_from_slice(coordinate(key, iana::Ec2KeyParameter::X.to_i64())?);
                point.extend_from_slice(coordinate(key, iana::Ec2KeyParameter::Y.to_i64())?);
                p256::ecdsa::VerifyingKey::from_sec1_bytes(&point)
                    .map(Self::Es256)
                    .map_err(|_| PasskeyRefusal::UnsupportedKey)
            }
            (
                RegisteredLabel::Assigned(iana::KeyType::OKP),
                Some(RegisteredLabelWithPrivate::Assigned(iana::Algorithm::EdDSA)),
            ) if curve_is(
                key,
                iana::OkpKeyParameter::Crv.to_i64(),
                iana::EllipticCurve::Ed25519,
            ) =>
            {
                let x: [u8; 32] = coordinate(key, iana::OkpKeyParameter::X.to_i64())?
                    .try_into()
                    .map_err(|_| PasskeyRefusal::UnsupportedKey)?;
                ed25519_dalek::VerifyingKey::from_bytes(&x)
                    .map(Self::EdDsa)
                    .map_err(|_| PasskeyRefusal::UnsupportedKey)
            }
            (
                RegisteredLabel::Assigned(iana::KeyType::RSA),
                Some(RegisteredLabelWithPrivate::Assigned(iana::Algorithm::RS256)),
            ) => rsa::PublicKey::new_with_size_limits(
                rsa_part(key, iana::RsaKeyParameter::N)?,
                rsa_part(key, iana::RsaKeyParameter::E)?,
                MIN_RSA_MODULUS_BITS..=rsa::PublicKey::MAX_SIZE,
            )
            .map(|k| Self::Rs256(rsa::pkcs1v15::VerifyingKey::new(k)))
            .map_err(|_| PasskeyRefusal::UnsupportedKey),
            _ => Err(PasskeyRefusal::UnsupportedKey),
        }
    }

    pub fn decode(cose: &[u8]) -> Result<Self, PasskeyRefusal> {
        Self::from_cose(&CoseKey::from_slice(cose).map_err(|_| PasskeyRefusal::UnsupportedKey)?)
    }

    const fn algorithm(&self) -> iana::Algorithm {
        match self {
            Self::Es256(_) => iana::Algorithm::ES256,
            Self::EdDsa(_) => iana::Algorithm::EdDSA,
            Self::Rs256(_) => iana::Algorithm::RS256,
        }
    }

    pub fn verify(
        &self,
        auth_data: &[u8],
        client_data_json: &[u8],
        signature: &[u8],
    ) -> Result<(), PasskeyRefusal> {
        let mut signed = auth_data.to_vec();
        signed.extend_from_slice(Sha256::digest(client_data_json).as_slice());
        let verified = match self {
            Self::Es256(key) => p256::ecdsa::Signature::from_der(signature)
                .is_ok_and(|sig| key.verify(&signed, &sig).is_ok()),
            Self::EdDsa(key) => ed25519_dalek::Signature::from_slice(signature)
                .is_ok_and(|sig| key.verify_strict(&signed, &sig).is_ok()),
            Self::Rs256(key) => rsa::pkcs1v15::Signature::try_from(signature)
                .is_ok_and(|sig| key.verify(&signed, &sig).is_ok()),
        };
        verified.then_some(()).ok_or(PasskeyRefusal::BadSignature)
    }
}

fn unique_keys(value: &Value) -> bool {
    match value {
        Value::Map(entries) => entries.iter().enumerate().all(|(i, (k, v))| {
            !entries.iter().take(i).any(|(seen, _)| seen == k) && unique_keys(k) && unique_keys(v)
        }),
        Value::Array(items) => items.iter().all(unique_keys),
        Value::Tag(_, inner) => unique_keys(inner),
        Value::Integer(_)
        | Value::Bytes(_)
        | Value::Float(_)
        | Value::Text(_)
        | Value::Bool(_)
        | Value::Null
        | _ => true,
    }
}

fn next_item(bytes: &mut &[u8]) -> Option<Value> {
    ciborium::de::from_reader::<Value, _>(bytes)
        .ok()
        .filter(unique_keys)
}

fn whole_item(mut bytes: &[u8]) -> Option<Value> {
    next_item(&mut bytes).filter(|_| bytes.is_empty())
}

fn fully_consumed(bytes: &[u8], flags: Flags) -> Option<()> {
    let mut rest = bytes.get(37..)?;
    if flags.contains(Flags::AT) {
        let id_len = usize::from(u16::from_be_bytes(rest.get(16..18)?.try_into().ok()?));
        if id_len > MAX_CREDENTIAL_ID {
            return None;
        }
        rest = rest.get(18 + id_len..)?;
        next_item(&mut rest)?;
    }
    if flags.contains(Flags::ED) {
        next_item(&mut rest)?;
    }
    rest.is_empty().then_some(())
}

pub fn client_data(
    json: &[u8],
    ty: ClientDataType,
    expected: Expected<'_>,
) -> Result<(), PasskeyRefusal> {
    if json.len() > MAX_CLIENT_DATA_JSON {
        return Err(PasskeyRefusal::ClientData);
    }
    let data: CollectedClientData =
        serde_json::from_slice(json).map_err(|_| PasskeyRefusal::ClientData)?;
    if data.ty != ty {
        return Err(PasskeyRefusal::WrongType);
    }
    let sent = utils::encoding::base64url_decode(&data.challenge)
        .map_err(|_| PasskeyRefusal::WrongChallenge)?;
    if !bool::from(sent.as_slice().ct_eq(expected.challenge)) {
        return Err(PasskeyRefusal::WrongChallenge);
    }
    if !expected.rp.origins.contains(&data.origin) {
        return Err(PasskeyRefusal::WrongOrigin);
    }
    if data.cross_origin == Some(true) {
        return Err(PasskeyRefusal::CrossOrigin);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct NewCredential {
    pub aaguid: [u8; 16],
    pub id: Vec<u8>,
    pub cose: Vec<u8>,
    pub key: CredentialKey,
}

#[orca::object(no_schema, copy, eq, rename_all = "snake_case")]
pub enum PasskeyBackup {
    Ineligible,
    Eligible,
    BackedUp,
}

#[derive(Debug, Clone)]
pub struct Authenticated {
    pub sign_count: u32,
    pub backup: PasskeyBackup,
    pub credential: Option<NewCredential>,
}

pub fn authenticator_data(
    bytes: &[u8],
    rp: &RelyingParty,
) -> Result<Authenticated, PasskeyRefusal> {
    let data =
        AuthenticatorData::from_slice(bytes).map_err(|_| PasskeyRefusal::AuthenticatorData)?;
    fully_consumed(bytes, data.flags).ok_or(PasskeyRefusal::AuthenticatorData)?;
    if data.rp_id_hash() != Sha256::digest(rp.id.as_bytes()).as_slice() {
        return Err(PasskeyRefusal::WrongRpId);
    }
    if !data.flags.contains(Flags::UP) {
        return Err(PasskeyRefusal::UserNotPresent);
    }
    if !data.flags.contains(Flags::UV) {
        return Err(PasskeyRefusal::UserNotVerified);
    }
    let backup = match (
        data.flags.contains(Flags::BE),
        data.flags.contains(Flags::BS),
    ) {
        (false, false) => PasskeyBackup::Ineligible,
        (true, false) => PasskeyBackup::Eligible,
        (true, true) => PasskeyBackup::BackedUp,
        (false, true) => return Err(PasskeyRefusal::AuthenticatorData),
    };
    let credential = data
        .attested_credential_data
        .map(|acd| {
            Ok(NewCredential {
                aaguid: acd.aaguid.0,
                id: acd.credential_id().to_vec(),
                key: CredentialKey::from_cose(&acd.key)?,
                cose: acd
                    .key
                    .to_vec()
                    .map_err(|_| PasskeyRefusal::UnsupportedKey)?,
            })
        })
        .transpose()?;
    Ok(Authenticated {
        sign_count: data.counter.unwrap_or_default(),
        backup,
        credential,
    })
}

fn entry<'a>(map: &'a [(Value, Value)], name: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_text() == Some(name))
        .map(|(_, v)| v)
}

fn packed_self_attestation(
    statement: &[(Value, Value)],
    key: &CredentialKey,
    auth_data: &[u8],
    client_data_json: &[u8],
) -> Result<(), PasskeyRefusal> {
    if entry(statement, "x5c").is_some() || entry(statement, "ecdaaKeyId").is_some() {
        return Err(PasskeyRefusal::UnsupportedAttestation);
    }
    let alg = entry(statement, "alg")
        .and_then(Value::as_integer)
        .and_then(|a| i64::try_from(a).ok())
        .ok_or(PasskeyRefusal::AttestationObject)?;
    if alg != key.algorithm().to_i64() {
        return Err(PasskeyRefusal::AlgorithmMismatch);
    }
    let sig = entry(statement, "sig")
        .and_then(Value::as_bytes)
        .ok_or(PasskeyRefusal::AttestationObject)?;
    key.verify(auth_data, client_data_json, sig)
}

#[derive(Debug, Clone)]
pub struct PasskeyRegistration {
    pub authenticated: Authenticated,
    pub credential: NewCredential,
}

pub fn register(
    expected: Expected<'_>,
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<PasskeyRegistration, PasskeyRefusal> {
    client_data(client_data_json, ClientDataType::Create, expected)?;
    if attestation_object.len() > MAX_ATTESTATION_OBJECT {
        return Err(PasskeyRefusal::AttestationObject);
    }
    let object = whole_item(attestation_object).ok_or(PasskeyRefusal::AttestationObject)?;
    let object = object.as_map().ok_or(PasskeyRefusal::AttestationObject)?;
    let fmt = entry(object, "fmt")
        .and_then(Value::as_text)
        .ok_or(PasskeyRefusal::AttestationObject)?;
    let auth_data = entry(object, "authData")
        .and_then(Value::as_bytes)
        .ok_or(PasskeyRefusal::AttestationObject)?;
    let statement = entry(object, "attStmt")
        .and_then(Value::as_map)
        .ok_or(PasskeyRefusal::AttestationObject)?;
    let mut authenticated = authenticator_data(auth_data, expected.rp)?;
    let credential = authenticated
        .credential
        .take()
        .ok_or(PasskeyRefusal::NoCredential)?;
    match fmt {
        "none" if statement.is_empty() => {}
        "packed" => {
            packed_self_attestation(statement, &credential.key, auth_data, client_data_json)?;
        }
        _ => return Err(PasskeyRefusal::UnsupportedAttestation),
    }
    Ok(PasskeyRegistration {
        authenticated,
        credential,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignCounters {
    pub stored: u32,
    pub verified_here: u32,
}

impl SignCounters {
    #[must_use]
    pub const fn local(count: u32) -> Self {
        Self {
            stored: count,
            verified_here: count,
        }
    }
}

pub const fn sign_count(counters: SignCounters, new: u32) -> Result<(), PasskeyRefusal> {
    let SignCounters {
        stored,
        verified_here,
    } = counters;
    let raised_by_peer = verified_here < stored && new > verified_here;
    if (stored != 0 || new != 0) && new <= stored && !raised_by_peer {
        return Err(PasskeyRefusal::CounterRollback);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct Assertion<'a> {
    pub client_data_json: &'a [u8],
    pub authenticator_data: &'a [u8],
    pub signature: &'a [u8],
}

pub fn assert(
    expected: Expected<'_>,
    key: &CredentialKey,
    counters: SignCounters,
    assertion: Assertion<'_>,
) -> Result<Authenticated, PasskeyRefusal> {
    client_data(assertion.client_data_json, ClientDataType::Get, expected)?;
    let authenticated = authenticator_data(assertion.authenticator_data, expected.rp)?;
    if authenticated.credential.is_some() {
        return Err(PasskeyRefusal::AuthenticatorData);
    }
    key.verify(
        assertion.authenticator_data,
        assertion.client_data_json,
        assertion.signature,
    )?;
    sign_count(counters, authenticated.sign_count)?;
    Ok(authenticated)
}
