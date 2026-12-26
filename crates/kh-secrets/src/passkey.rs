//! Passkeys: the server side of WebAuthn (ADR-0021).
//!
//! The browser does the talking to the device; this module checks what
//! comes back, following "Registering a New Credential" and "Verifying an
//! Authentication Assertion" in the W3C recommendation. Three choices keep
//! it small:
//!
//! - No attestation. The panel does not care which model a passkey lives
//!   on, so the browser's `getPublicKey()` (a DER SubjectPublicKeyInfo)
//!   replaces parsing the CBOR attestation object. Neither is signed.
//! - User verification (fingerprint, face or PIN) is always required.
//! - No framing: an answer made inside another site's page is refused.

use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1, ED25519, ParsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
    VerificationAlgorithm,
};
use data_encoding::BASE64URL_NOPAD;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{SecretError, random_bytes};

pub const CHALLENGE_LEN: usize = 32;
/// The longest credential id the specification allows.
pub const MAX_CREDENTIAL_ID: usize = 1023;

const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
const BACKUP_ELIGIBLE: u8 = 0x08;
const BACKED_UP: u8 = 0x10;
const HAS_CREDENTIAL: u8 = 0x40;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PasskeyError {
    #[error("the browser's answer is malformed")]
    Malformed,
    #[error("the answer belongs to another request")]
    WrongChallenge,
    #[error("the answer was made on another address")]
    WrongOrigin,
    #[error("the device did not check who is using it")]
    UserNotVerified,
    #[error("the panel cannot use this kind of passkey")]
    UnsupportedKey,
    #[error("the signature does not match")]
    BadSignature,
    #[error("the passkey's counter went backwards; it may have been copied")]
    CounterWentBack,
}

type Result<T> = std::result::Result<T, PasskeyError>;

/// Random bytes the browser must have signed; used once.
pub type Challenge = [u8; CHALLENGE_LEN];

pub fn new_challenge() -> std::result::Result<Challenge, SecretError> {
    let mut c = [0u8; CHALLENGE_LEN];
    random_bytes(&mut c)?;
    Ok(c)
}

/// Signature algorithms the panel accepts. Between them they cover phones,
/// Windows Hello (RS256 on many TPMs), password managers and security keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Es256,
    EdDsa,
    Rs256,
}

impl Algorithm {
    /// In order of preference.
    pub const ALL: [Algorithm; 3] = [Algorithm::Es256, Algorithm::EdDsa, Algorithm::Rs256];

    /// The COSE algorithm number WebAuthn uses.
    pub fn cose(self) -> i64 {
        match self {
            Algorithm::Es256 => -7,
            Algorithm::EdDsa => -8,
            Algorithm::Rs256 => -257,
        }
    }

    pub fn from_cose(id: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.cose() == id)
    }

    fn verifier(self) -> &'static dyn VerificationAlgorithm {
        match self {
            Algorithm::Es256 => &ECDSA_P256_SHA256_ASN1,
            Algorithm::EdDsa => &ED25519,
            Algorithm::Rs256 => &RSA_PKCS1_2048_8192_SHA256,
        }
    }
}

/// The address the panel is open at. A browser ties each passkey to the
/// host name and will not use it anywhere else, which is what makes
/// passkeys useless to a phishing site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    origin: String,
    id: String,
}

impl RelyingParty {
    /// `None` where browsers offer no passkeys: plain HTTP on anything but
    /// `localhost`, and IP addresses (so not `http://127.0.0.1:8470`).
    pub fn from_origin(origin: &str) -> Option<Self> {
        let origin = origin.to_ascii_lowercase();
        let (secure, authority) = match origin.strip_prefix("https://") {
            Some(a) => (true, a),
            None => (false, origin.strip_prefix("http://")?),
        };
        let id = host_name(authority)?.to_owned();
        (secure || id == "localhost").then_some(Self { origin, id })
    }

    /// The host name passkeys made here are tied to.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// The host name in a `Host` header or URL authority, without the port.
/// `None` for IP addresses and anything malformed.
pub fn host_name(authority: &str) -> Option<&str> {
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let ok = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
            ok.then_some(host)?
        }
        None => authority,
    };
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let last = host.rsplit('.').next()?;
    let ok = host.len() <= 253
        && host.split('.').all(label_ok)
        && last.bytes().any(|b| b.is_ascii_lowercase());
    ok.then_some(host)
}

/// A new passkey as the browser reports it.
#[derive(Debug, Clone, Copy)]
pub struct Registration<'a> {
    pub client_data_json: &'a [u8],
    pub authenticator_data: &'a [u8],
    /// DER SubjectPublicKeyInfo.
    pub public_key: &'a [u8],
    /// COSE algorithm number.
    pub algorithm: i64,
}

/// What the panel stores about a passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub id: Vec<u8>,
    /// DER SubjectPublicKeyInfo.
    pub public_key: Vec<u8>,
    pub algorithm: Algorithm,
    pub sign_count: u32,
    /// The device may copy it elsewhere, such as to a cloud account.
    pub backup_eligible: bool,
    pub backed_up: bool,
}

/// A signed answer to a sign-in or step-up request.
#[derive(Debug, Clone, Copy)]
pub struct Assertion<'a> {
    pub client_data_json: &'a [u8],
    pub authenticator_data: &'a [u8],
    pub signature: &'a [u8],
}

/// What changes in the stored passkey after it was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Used {
    pub sign_count: u32,
    pub backed_up: bool,
}

#[derive(Deserialize)]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: bool,
    #[serde(rename = "topOrigin")]
    top_origin: Option<String>,
}

/// The challenge an answer claims to be for, to look up the request.
pub fn claimed_challenge(client_data_json: &[u8]) -> Result<Challenge> {
    let data: ClientData =
        serde_json::from_slice(client_data_json).map_err(|_| PasskeyError::Malformed)?;
    BASE64URL_NOPAD
        .decode(data.challenge.as_bytes())
        .ok()
        .and_then(|c| Challenge::try_from(c).ok())
        .ok_or(PasskeyError::Malformed)
}

fn check_client_data(
    json: &[u8],
    kind: &str,
    rp: &RelyingParty,
    challenge: &Challenge,
) -> Result<()> {
    let data: ClientData = serde_json::from_slice(json).map_err(|_| PasskeyError::Malformed)?;
    if data.kind != kind {
        return Err(PasskeyError::Malformed);
    }
    if data.challenge != BASE64URL_NOPAD.encode(challenge) {
        return Err(PasskeyError::WrongChallenge);
    }
    if data.origin != rp.origin || data.cross_origin || data.top_origin.is_some() {
        return Err(PasskeyError::WrongOrigin);
    }
    Ok(())
}

/// The fixed part of the authenticator data, and what follows it.
struct AuthData<'a> {
    flags: u8,
    sign_count: u32,
    rest: &'a [u8],
}

impl AuthData<'_> {
    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

fn check_auth_data<'a>(bytes: &'a [u8], rp: &RelyingParty) -> Result<AuthData<'a>> {
    let (rp_hash, rest) = bytes
        .split_first_chunk::<32>()
        .ok_or(PasskeyError::Malformed)?;
    let (&[flags], rest) = rest
        .split_first_chunk::<1>()
        .ok_or(PasskeyError::Malformed)?;
    let (count, rest) = rest
        .split_first_chunk::<4>()
        .ok_or(PasskeyError::Malformed)?;
    let data = AuthData {
        flags,
        sign_count: u32::from_be_bytes(*count),
        rest,
    };
    if rp_hash.as_slice() != Sha256::digest(rp.id.as_bytes()).as_slice() {
        return Err(PasskeyError::WrongOrigin);
    }
    if !data.has(USER_PRESENT) || !data.has(USER_VERIFIED) {
        return Err(PasskeyError::UserNotVerified);
    }
    if data.has(BACKED_UP) && !data.has(BACKUP_ELIGIBLE) {
        return Err(PasskeyError::Malformed);
    }
    Ok(data)
}

/// Checks a new passkey and returns what to store.
pub fn verify_registration(
    rp: &RelyingParty,
    challenge: &Challenge,
    new: &Registration<'_>,
) -> Result<Credential> {
    check_client_data(new.client_data_json, "webauthn.create", rp, challenge)?;
    let data = check_auth_data(new.authenticator_data, rp)?;
    if !data.has(HAS_CREDENTIAL) {
        return Err(PasskeyError::Malformed);
    }
    // Attested credential data: model id (16), length (2), credential id.
    let (_model, rest) = data
        .rest
        .split_first_chunk::<16>()
        .ok_or(PasskeyError::Malformed)?;
    let (len, rest) = rest
        .split_first_chunk::<2>()
        .ok_or(PasskeyError::Malformed)?;
    let len = usize::from(u16::from_be_bytes(*len));
    let id = rest.get(..len).ok_or(PasskeyError::Malformed)?;
    if id.is_empty() || id.len() > MAX_CREDENTIAL_ID {
        return Err(PasskeyError::Malformed);
    }
    let algorithm = Algorithm::from_cose(new.algorithm).ok_or(PasskeyError::UnsupportedKey)?;
    ParsedPublicKey::new(algorithm.verifier(), new.public_key)
        .map_err(|_| PasskeyError::UnsupportedKey)?;
    Ok(Credential {
        id: id.to_vec(),
        public_key: new.public_key.to_vec(),
        algorithm,
        sign_count: data.sign_count,
        backup_eligible: data.has(BACKUP_ELIGIBLE),
        backed_up: data.has(BACKED_UP),
    })
}

fn verify_signature(algorithm: Algorithm, public_key: &[u8], signed: &Assertion<'_>) -> Result<()> {
    let mut message = signed.authenticator_data.to_vec();
    message.extend_from_slice(&Sha256::digest(signed.client_data_json));
    ParsedPublicKey::new(algorithm.verifier(), public_key)
        .map_err(|_| PasskeyError::UnsupportedKey)?
        .verify_sig(&message, signed.signature)
        .map_err(|_| PasskeyError::BadSignature)
}

/// Checks a signed answer against a stored passkey. The caller must have
/// checked that the passkey was made for `rp.id()` and must store the
/// returned counter.
pub fn verify_assertion(
    rp: &RelyingParty,
    challenge: &Challenge,
    stored: &Credential,
    signed: &Assertion<'_>,
) -> Result<Used> {
    check_client_data(signed.client_data_json, "webauthn.get", rp, challenge)?;
    let data = check_auth_data(signed.authenticator_data, rp)?;
    if data.has(BACKUP_ELIGIBLE) != stored.backup_eligible {
        return Err(PasskeyError::Malformed);
    }
    verify_signature(stored.algorithm, &stored.public_key, signed)?;
    // Devices that do not count always send 0.
    let counts = data.sign_count != 0 || stored.sign_count != 0;
    if counts && data.sign_count <= stored.sign_count {
        return Err(PasskeyError::CounterWentBack);
    }
    Ok(Used {
        sign_count: data.sign_count,
        backed_up: data.has(BACKED_UP),
    })
}

#[cfg(test)]
mod tests;
