//! Random bearer tokens. Only their SHA-256 hash is ever stored, so a copy
//! of the database does not contain a usable session or bootstrap token.

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{SecretError, random_bytes};

/// How every API token begins, so that people and secret scanners recognise
/// one: `keelhost_` and 52 characters from `a-z` and `2-7`.
pub const API_TOKEN_PREFIX: &str = "keelhost_";

/// A token as handed to the client. Redacted in `Debug`.
#[derive(Clone)]
pub struct Token(Zeroizing<String>);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

impl Token {
    /// 256 random bits, URL-safe base64: sessions and bootstrap tokens.
    pub fn generate() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        random_bytes(bytes.as_mut())?;
        Ok(Self(Zeroizing::new(BASE64URL_NOPAD.encode(bytes.as_ref()))))
    }

    /// 256 random bits for a script that calls the API (ADR-0034). Base32
    /// without `-`, so a double click selects all of it and no shell takes
    /// it for an option.
    pub fn api() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        random_bytes(bytes.as_mut())?;
        let mut raw = Zeroizing::new(BASE32_NOPAD.encode(bytes.as_ref()));
        raw.make_ascii_lowercase();
        Ok(Self(Zeroizing::new(format!(
            "{API_TOKEN_PREFIX}{}",
            raw.as_str()
        ))))
    }

    /// 80 random bits as `xxxx-xxxx-xxxx-xxxx` (base32, lowercase): recovery
    /// codes, which people may have to type.
    pub fn recovery_code() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 10]);
        random_bytes(bytes.as_mut())?;
        let raw = BASE32_NOPAD.encode(bytes.as_ref()).to_ascii_lowercase();
        let grouped: Vec<&str> = (0..4).map(|i| &raw[i * 4..i * 4 + 4]).collect();
        Ok(Self(Zeroizing::new(grouped.join("-"))))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn hash(&self) -> String {
        hash_token(&self.0)
    }
}

/// Hex SHA-256 of a presented token. Recovery codes are normalised first
/// (case, spaces and dashes) so typing variations still match.
pub fn hash_token(presented: &str) -> String {
    hex::encode(Sha256::digest(presented.trim().as_bytes()))
}

pub fn hash_recovery_code(presented: &str) -> String {
    let normalised: String = presented
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    hex::encode(Sha256::digest(normalised.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_hashed() {
        let a = Token::generate().unwrap();
        let b = Token::generate().unwrap();
        assert_ne!(a.expose(), b.expose());
        assert_eq!(a.expose().len(), 43);
        assert_eq!(a.hash(), hash_token(a.expose()));
        assert!(!format!("{a:?}").contains(a.expose()));
    }

    #[test]
    fn api_tokens_are_easy_to_recognise() {
        let t = Token::api().unwrap();
        let random = t.expose().strip_prefix(API_TOKEN_PREFIX).unwrap();
        assert_eq!(random.len(), 52);
        assert!(
            random
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
        );
        assert_ne!(t.expose(), Token::api().unwrap().expose());
        assert_eq!(t.hash(), hash_token(t.expose()));
    }

    #[test]
    fn recovery_codes_normalise() {
        let c = Token::recovery_code().unwrap();
        assert_eq!(c.expose().len(), 19);
        let typed = c.expose().to_uppercase().replace('-', " ");
        assert_eq!(hash_recovery_code(&typed), hash_recovery_code(c.expose()));
    }
}
