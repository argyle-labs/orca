use ciborium::Value;
use coset::iana::{self, EnumI64};
use coset::{CborSerializable, CoseKey, Label, RegisteredLabel, RegisteredLabelWithPrivate};
use p256::ecdsa::signature::Verifier;
use passkey_types::ctap2::{AuthenticatorData, Flags};
use passkey_types::webauthn::{ClientDataType, CollectedClientData};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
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

impl std::fmt::Display for Refusal {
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
            Self::UnsupportedKey => "the credential key is not ES256 or EdDSA",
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

impl std::error::Error for Refusal {}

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

#[derive(Debug, Clone, Copy)]
pub enum CredentialKey {
    Es256(p256::ecdsa::VerifyingKey),
    EdDsa(ed25519_dalek::VerifyingKey),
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

fn coordinate(key: &CoseKey, label: i64) -> Result<&[u8], Refusal> {
    param(key, label)
        .and_then(Value::as_bytes)
        .map(Vec::as_slice)
        .filter(|b| b.len() == 32)
        .ok_or(Refusal::UnsupportedKey)
}

impl CredentialKey {
    pub fn from_cose(key: &CoseKey) -> Result<Self, Refusal> {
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
                    .map_err(|_| Refusal::UnsupportedKey)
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
                    .map_err(|_| Refusal::UnsupportedKey)?;
                ed25519_dalek::VerifyingKey::from_bytes(&x)
                    .map(Self::EdDsa)
                    .map_err(|_| Refusal::UnsupportedKey)
            }
            _ => Err(Refusal::UnsupportedKey),
        }
    }

    pub fn decode(cose: &[u8]) -> Result<Self, Refusal> {
        Self::from_cose(&CoseKey::from_slice(cose).map_err(|_| Refusal::UnsupportedKey)?)
    }

    const fn algorithm(&self) -> iana::Algorithm {
        match self {
            Self::Es256(_) => iana::Algorithm::ES256,
            Self::EdDsa(_) => iana::Algorithm::EdDSA,
        }
    }

    pub fn verify(
        &self,
        auth_data: &[u8],
        client_data_json: &[u8],
        signature: &[u8],
    ) -> Result<(), Refusal> {
        let mut signed = auth_data.to_vec();
        signed.extend_from_slice(Sha256::digest(client_data_json).as_slice());
        let verified = match self {
            Self::Es256(key) => p256::ecdsa::Signature::from_der(signature)
                .is_ok_and(|sig| key.verify(&signed, &sig).is_ok()),
            Self::EdDsa(key) => ed25519_dalek::Signature::from_slice(signature)
                .is_ok_and(|sig| key.verify_strict(&signed, &sig).is_ok()),
        };
        verified.then_some(()).ok_or(Refusal::BadSignature)
    }
}

pub fn client_data(json: &[u8], ty: ClientDataType, expected: Expected<'_>) -> Result<(), Refusal> {
    let data: CollectedClientData =
        serde_json::from_slice(json).map_err(|_| Refusal::ClientData)?;
    if data.ty != ty {
        return Err(Refusal::WrongType);
    }
    let sent =
        utils::encoding::base64url_decode(&data.challenge).map_err(|_| Refusal::WrongChallenge)?;
    if !bool::from(sent.as_slice().ct_eq(expected.challenge)) {
        return Err(Refusal::WrongChallenge);
    }
    if !expected.rp.origins.contains(&data.origin) {
        return Err(Refusal::WrongOrigin);
    }
    if data.cross_origin == Some(true) {
        return Err(Refusal::CrossOrigin);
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

#[derive(Debug, Clone)]
pub struct Authenticated {
    pub sign_count: u32,
    pub backup_eligible: bool,
    pub backed_up: bool,
    pub credential: Option<NewCredential>,
}

pub fn authenticator_data(bytes: &[u8], rp: &RelyingParty) -> Result<Authenticated, Refusal> {
    let data = AuthenticatorData::from_slice(bytes).map_err(|_| Refusal::AuthenticatorData)?;
    if data.rp_id_hash() != Sha256::digest(rp.id.as_bytes()).as_slice() {
        return Err(Refusal::WrongRpId);
    }
    if !data.flags.contains(Flags::UP) {
        return Err(Refusal::UserNotPresent);
    }
    if !data.flags.contains(Flags::UV) {
        return Err(Refusal::UserNotVerified);
    }
    let backup_eligible = data.flags.contains(Flags::BE);
    let backed_up = data.flags.contains(Flags::BS);
    if backed_up && !backup_eligible {
        return Err(Refusal::AuthenticatorData);
    }
    let credential = data
        .attested_credential_data
        .map(|acd| {
            Ok(NewCredential {
                aaguid: acd.aaguid.0,
                id: acd.credential_id().to_vec(),
                key: CredentialKey::from_cose(&acd.key)?,
                cose: acd.key.to_vec().map_err(|_| Refusal::UnsupportedKey)?,
            })
        })
        .transpose()?;
    Ok(Authenticated {
        sign_count: data.counter.unwrap_or_default(),
        backup_eligible,
        backed_up,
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
) -> Result<(), Refusal> {
    if entry(statement, "x5c").is_some() || entry(statement, "ecdaaKeyId").is_some() {
        return Err(Refusal::UnsupportedAttestation);
    }
    let alg = entry(statement, "alg")
        .and_then(Value::as_integer)
        .and_then(|a| i64::try_from(a).ok())
        .ok_or(Refusal::AttestationObject)?;
    if alg != key.algorithm().to_i64() {
        return Err(Refusal::AlgorithmMismatch);
    }
    let sig = entry(statement, "sig")
        .and_then(Value::as_bytes)
        .ok_or(Refusal::AttestationObject)?;
    key.verify(auth_data, client_data_json, sig)
}

#[derive(Debug, Clone)]
pub struct Registration {
    pub authenticated: Authenticated,
    pub credential: NewCredential,
}

pub fn register(
    expected: Expected<'_>,
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<Registration, Refusal> {
    client_data(client_data_json, ClientDataType::Create, expected)?;
    let object: Value =
        ciborium::de::from_reader(attestation_object).map_err(|_| Refusal::AttestationObject)?;
    let object = object.as_map().ok_or(Refusal::AttestationObject)?;
    let fmt = entry(object, "fmt")
        .and_then(Value::as_text)
        .ok_or(Refusal::AttestationObject)?;
    let auth_data = entry(object, "authData")
        .and_then(Value::as_bytes)
        .ok_or(Refusal::AttestationObject)?;
    let statement = entry(object, "attStmt")
        .and_then(Value::as_map)
        .ok_or(Refusal::AttestationObject)?;
    let mut authenticated = authenticator_data(auth_data, expected.rp)?;
    let credential = authenticated
        .credential
        .take()
        .ok_or(Refusal::NoCredential)?;
    match fmt {
        "none" if statement.is_empty() => {}
        "packed" => {
            packed_self_attestation(statement, &credential.key, auth_data, client_data_json)?;
        }
        _ => return Err(Refusal::UnsupportedAttestation),
    }
    Ok(Registration {
        authenticated,
        credential,
    })
}

pub const fn sign_count(stored: u32, new: u32) -> Result<(), Refusal> {
    if (stored != 0 || new != 0) && new <= stored {
        return Err(Refusal::CounterRollback);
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
    stored_count: u32,
    assertion: Assertion<'_>,
) -> Result<Authenticated, Refusal> {
    client_data(assertion.client_data_json, ClientDataType::Get, expected)?;
    let authenticated = authenticator_data(assertion.authenticator_data, expected.rp)?;
    key.verify(
        assertion.authenticator_data,
        assertion.client_data_json,
        assertion.signature,
    )?;
    sign_count(stored_count, authenticated.sign_count)?;
    Ok(authenticated)
}
