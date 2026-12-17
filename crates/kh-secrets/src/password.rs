//! Argon2id password hashing with the crate's defaults (19 MiB, t=2, p=1,
//! the OWASP baseline), which fits a 1 GB VPS.

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};

use crate::{SecretError, random_bytes};

/// Passwords shorter than this are refused at setup.
pub const MIN_PASSWORD_LEN: usize = 12;
/// Upper bound, so a huge body cannot make hashing expensive.
pub const MAX_PASSWORD_LEN: usize = 256;

/// Returns a PHC string (`$argon2id$v=19$...`).
pub fn hash(password: &str) -> Result<String, SecretError> {
    let mut salt = [0u8; 16];
    random_bytes(&mut salt)?;
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| SecretError::PasswordHash)
}

/// Constant-time verification. A malformed stored hash verifies as false.
pub fn verify(password: &str, phc: &str) -> bool {
    password.len() <= MAX_PASSWORD_LEN
        && Argon2::default()
            .verify_password(password.as_bytes(), phc)
            .is_ok()
}

/// A valid hash of a random password. Login verifies against it when the
/// username is unknown, so both paths take the same time.
pub fn dummy_hash() -> &'static str {
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$9oqlZ0lEdbqXUB2kpMcIzhgHmoD8lNYBKnEOFVuSnhs"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let h = hash("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify("correct horse battery", &h));
        assert!(!verify("wrong horse battery", &h));
        assert!(!verify("x", "not a phc string"));
        assert!(!verify("anything", dummy_hash()));
    }
}
