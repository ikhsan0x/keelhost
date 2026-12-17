//! Encryption at rest. Layout of a sealed value:
//!
//! ```text
//! version (1 byte = 1) | key id (8 bytes) | nonce (24 bytes) | ciphertext+tag
//! ```
//!
//! The associated data is `scope \0 name`, so a sealed value copied to
//! another row (another app, another variable) fails to decrypt.

use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use crate::{SecretError, random_bytes};

const VERSION: u8 = 1;
const KEY_ID_LEN: usize = 8;
const NONCE_LEN: usize = 24;
const HEADER_LEN: usize = 1 + KEY_ID_LEN + NONCE_LEN;

/// Name of the systemd credential that holds the master key.
pub const CREDENTIAL_NAME: &str = "keelhost-master-key";

/// The 256-bit master key. Wiped from memory on drop.
pub struct MasterKey {
    key: [u8; 32],
    id: [u8; KEY_ID_LEN],
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MasterKey(id={})", self.id_hex())
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl MasterKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        // The id identifies the key without revealing it.
        let digest = Sha256::new()
            .chain_update(b"keelhost master key id v1")
            .chain_update(bytes)
            .finalize();
        let mut id = [0u8; KEY_ID_LEN];
        id.copy_from_slice(&digest[..KEY_ID_LEN]);
        Self { key: bytes, id }
    }

    pub fn generate() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        random_bytes(bytes.as_mut())?;
        Ok(Self::from_bytes(*bytes))
    }

    /// Parses 64 hex characters (surrounding whitespace allowed).
    pub fn from_hex(text: &str) -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(text.trim(), bytes.as_mut()).map_err(|_| SecretError::BadMasterKey)?;
        Ok(Self::from_bytes(*bytes))
    }

    /// Hex encoding, for writing a newly generated key into systemd-creds.
    pub fn to_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(self.key))
    }

    /// Reads the key from `$CREDENTIALS_DIRECTORY/keelhost-master-key`, or
    /// from `path` when given (development and tests).
    pub fn load(path: Option<&Path>) -> Result<Self, SecretError> {
        let path = match path {
            Some(p) => p.to_path_buf(),
            None => std::env::var_os("CREDENTIALS_DIRECTORY")
                .map(|d| Path::new(&d).join(CREDENTIAL_NAME))
                .ok_or(SecretError::BadMasterKey)?,
        };
        let text =
            Zeroizing::new(std::fs::read_to_string(path).map_err(|_| SecretError::BadMasterKey)?);
        Self::from_hex(&text)
    }

    pub fn id_hex(&self) -> String {
        hex::encode(self.id)
    }

    fn cipher(&self) -> Result<XChaCha20Poly1305, SecretError> {
        XChaCha20Poly1305::new_from_slice(&self.key).map_err(|_| SecretError::BadMasterKey)
    }

    /// Encrypts `plaintext` for (`scope`, `name`).
    pub fn seal(&self, scope: &str, name: &str, plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
        let mut nonce = [0u8; NONCE_LEN];
        random_bytes(&mut nonce)?;
        let aad = aad(scope, name);
        let ct = self
            .cipher()?
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretError::Decrypt)?;
        let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
        out.push(VERSION);
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypts a value sealed for (`scope`, `name`).
    pub fn open(
        &self,
        scope: &str,
        name: &str,
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, SecretError> {
        if sealed.len() < HEADER_LEN + 16 || sealed[0] != VERSION {
            return Err(SecretError::Malformed);
        }
        let key_id = &sealed[1..1 + KEY_ID_LEN];
        if key_id != self.id {
            return Err(SecretError::WrongKey {
                found: hex::encode(key_id),
                expected: self.id_hex(),
            });
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&sealed[1 + KEY_ID_LEN..HEADER_LEN]);
        let aad = aad(scope, name);
        self.cipher()?
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &sealed[HEADER_LEN..],
                    aad: &aad,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| SecretError::Decrypt)
    }
}

fn aad(scope: &str, name: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(scope.len() + name.len() + 1);
    v.extend_from_slice(scope.as_bytes());
    v.push(0);
    v.extend_from_slice(name.as_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_binding() {
        let key = MasterKey::generate().unwrap();
        let sealed = key
            .seal("app:blog", "DATABASE_URL", b"postgres://x")
            .unwrap();
        assert_eq!(
            key.open("app:blog", "DATABASE_URL", &sealed)
                .unwrap()
                .as_slice(),
            b"postgres://x"
        );
        // Bound to scope and name.
        assert!(key.open("app:shop", "DATABASE_URL", &sealed).is_err());
        assert!(key.open("app:blog", "OTHER", &sealed).is_err());
        // Tampering is detected.
        let mut bad = sealed.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(matches!(
            key.open("app:blog", "DATABASE_URL", &bad),
            Err(SecretError::Decrypt)
        ));
        // Another key is recognised as such.
        let other = MasterKey::generate().unwrap();
        assert!(matches!(
            other.open("app:blog", "DATABASE_URL", &sealed),
            Err(SecretError::WrongKey { .. })
        ));
        // Nonces differ, so equal plaintexts give different ciphertexts.
        assert_ne!(
            sealed,
            key.seal("app:blog", "DATABASE_URL", b"postgres://x")
                .unwrap()
        );
    }

    #[test]
    fn hex_round_trip_and_debug_redaction() {
        let key = MasterKey::generate().unwrap();
        let again = MasterKey::from_hex(&key.to_hex()).unwrap();
        assert_eq!(key.id_hex(), again.id_hex());
        assert!(!format!("{key:?}").contains(key.to_hex().as_str()));
        assert!(MasterKey::from_hex("abcd").is_err());
    }
}
