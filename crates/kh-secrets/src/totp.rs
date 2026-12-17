//! RFC 6238 TOTP: SHA-1, 6 digits, 30-second steps, which every
//! authenticator app supports. Codes are accepted one step either side of
//! now, and a step can be used only once (the caller stores the last used
//! step and passes it back in).

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{SecretError, random_bytes};

pub const STEP_SECS: u64 = 30;
pub const DIGITS: u32 = 6;
/// Steps accepted either side of the current one (clock drift).
pub const SKEW_STEPS: u64 = 1;

/// A 160-bit TOTP secret. Wiped on drop, redacted in `Debug`.
#[derive(Clone)]
pub struct TotpSecret(Zeroizing<Vec<u8>>);

impl std::fmt::Debug for TotpSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TotpSecret(<redacted>)")
    }
}

impl TotpSecret {
    pub fn generate() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new(vec![0u8; 20]);
        random_bytes(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(Zeroizing::new(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Base32 (no padding), as typed into an authenticator app.
    pub fn to_base32(&self) -> Zeroizing<String> {
        Zeroizing::new(BASE32_NOPAD.encode(&self.0))
    }

    /// `otpauth://` URI for a QR code. `issuer` and `account` must already be
    /// safe for a URI path (the panel passes "Keelhost" and a validated
    /// username).
    pub fn otpauth_uri(&self, issuer: &str, account: &str) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "otpauth://totp/{issuer}:{account}?secret={}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECS}",
            self.to_base32().as_str()
        ))
    }

    /// The code for a given step.
    pub fn code_at_step(&self, step: u64) -> u32 {
        // HMAC accepts keys of any length, so this cannot fail.
        let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(&self.0) else {
            return u32::MAX;
        };
        mac.update(&step.to_be_bytes());
        let digest = mac.finalize().into_bytes();
        let offset = usize::from(digest[digest.len() - 1] & 0x0f);
        let bin = u32::from_be_bytes([
            digest[offset] & 0x7f,
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]);
        bin % 10u32.pow(DIGITS)
    }

    /// Checks `code` at unix time `now`. Returns the matched step if it is
    /// newer than `last_used_step`; the caller must store it.
    pub fn verify(&self, code: &str, now: u64, last_used_step: u64) -> Option<u64> {
        let code = code.trim();
        if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let current = now / STEP_SECS;
        let mut matched = None;
        // Check every candidate step so timing does not reveal which matched.
        for step in current.saturating_sub(SKEW_STEPS)..=current + SKEW_STEPS {
            let expected = format!(
                "{:0width$}",
                self.code_at_step(step),
                width = DIGITS as usize
            );
            if bool::from(expected.as_bytes().ct_eq(code.as_bytes())) && step > last_used_step {
                matched = Some(step);
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 appendix B, SHA-1 key "12345678901234567890", 8 digits;
    /// the 6-digit code is the last six digits.
    #[test]
    fn rfc6238_vectors() {
        let s = TotpSecret::from_bytes(b"12345678901234567890");
        for (time, code8) in [
            (59u64, 94_287_082u32),
            (1_111_111_109, 7_081_804),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
        ] {
            assert_eq!(
                s.code_at_step(time / STEP_SECS),
                code8 % 1_000_000,
                "t={time}"
            );
        }
    }

    #[test]
    fn verify_window_and_replay() {
        let s = TotpSecret::generate().unwrap();
        let now = 1_700_000_000;
        let step = now / STEP_SECS;
        let code = format!("{:06}", s.code_at_step(step));
        assert_eq!(s.verify(&code, now, 0), Some(step));
        // Replay of the same step is refused.
        assert_eq!(s.verify(&code, now, step), None);
        // One step of drift is fine, two are not.
        assert_eq!(s.verify(&code, now + STEP_SECS, 0), Some(step));
        assert_eq!(s.verify(&code, now + 2 * STEP_SECS, 0), None);
        assert_eq!(s.verify("12345", now, 0), None);
        assert_eq!(s.verify("abcdef", now, 0), None);
        assert!(!format!("{s:?}").contains(s.to_base32().as_str()));
    }
}
