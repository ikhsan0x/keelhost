//! Credentials and secrets for the panel (see ADR-0009):
//!
//! - [`vault`]: XChaCha20-Poly1305 encryption at rest under a master key
//!   that systemd-creds hands to the panel. Every sealed value records the
//!   id of the key that sealed it, and is bound to its scope and name.
//! - [`password`]: Argon2id password hashing.
//! - [`totp`]: RFC 6238 one-time codes with replay protection.
//! - [`passkey`]: the server side of WebAuthn.
//! - [`token`]: random tokens (sessions, bootstrap, recovery codes) that
//!   are stored only as SHA-256 hashes.
//! - [`hook`]: the shared secret of a webhook and how Git hosts sign.
//!
//! Nothing in this crate logs, and every type holding a secret redacts it
//! in `Debug`.

pub mod hook;
pub mod passkey;
pub mod password;
pub mod token;
pub mod totp;
pub mod vault;

pub use hook::HookSecret;
pub use token::Token;
pub use totp::TotpSecret;
pub use vault::MasterKey;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("the system random number generator failed")]
    Rng,
    #[error("master key must be exactly 32 bytes (64 hex characters)")]
    BadMasterKey,
    #[error("sealed value was made with key {found}, but the loaded key is {expected}")]
    WrongKey { found: String, expected: String },
    #[error("sealed value is malformed")]
    Malformed,
    #[error("decryption failed: wrong key, or the value was tampered with")]
    Decrypt,
    #[error("password hashing failed")]
    PasswordHash,
}

/// Fills `buf` from the operating system's CSPRNG.
pub fn random_bytes(buf: &mut [u8]) -> Result<(), SecretError> {
    getrandom::fill(buf).map_err(|_| SecretError::Rng)
}
