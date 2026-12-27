//! The shared secret of a webhook (ADR-0035), and the ways Git hosts use
//! one to prove that a request is theirs.

use data_encoding::{BASE64, HEXLOWER_PERMISSIVE};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{SecretError, random_bytes};

/// How Standard Webhooks marks a secret. GitLab accepts only this form as
/// a signing token; to every other host it is ordinary text.
const PREFIX: &str = "whsec_";

/// Redacted in `Debug`, wiped on drop.
#[derive(Clone)]
pub struct HookSecret(Zeroizing<String>);

impl std::fmt::Debug for HookSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HookSecret(<redacted>)")
    }
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    parts.iter().for_each(|p| mac.update(p));
    Some(mac)
}

impl HookSecret {
    /// `whsec_` and 256 random bits in base64.
    pub fn generate() -> Result<Self, SecretError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        random_bytes(bytes.as_mut())?;
        let text = Zeroizing::new(BASE64.encode(bytes.as_ref()));
        Ok(Self(Zeroizing::new(format!("{PREFIX}{}", text.as_str()))))
    }

    /// One that was generated earlier.
    pub fn from_text(text: &str) -> Self {
        Self(Zeroizing::new(text.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// HMAC-SHA256 of the body in hex, keyed with the secret as text:
    /// GitHub, Gitea, Forgejo and Bitbucket.
    pub fn signed_body(&self, body: &[u8], signature: &str) -> bool {
        let Ok(signature) = HEXLOWER_PERMISSIVE.decode(signature.as_bytes()) else {
            return false;
        };
        mac(self.0.as_bytes(), &[body]).is_some_and(|m| m.verify_slice(&signature).is_ok())
    }

    /// A `webhook-signature` header as Standard Webhooks defines it, which
    /// GitLab sends when it has a signing token. The key is what the secret
    /// encodes, and the id and time are signed too.
    pub fn signed_message(&self, id: &str, time: &str, body: &[u8], signatures: &str) -> bool {
        let Some(key) = self
            .0
            .strip_prefix(PREFIX)
            .and_then(|k| BASE64.decode(k.as_bytes()).ok())
            .map(Zeroizing::new)
        else {
            return false;
        };
        let parts: [&[u8]; 5] = [id.as_bytes(), b".", time.as_bytes(), b".", body];
        signatures
            .split(' ')
            .filter_map(|s| BASE64.decode(s.strip_prefix("v1,")?.as_bytes()).ok())
            .any(|s| mac(&key, &parts).is_some_and(|m| m.verify_slice(&s).is_ok()))
    }

    /// The secret itself, as GitLab sends its "secret token".
    pub fn is(&self, presented: &str) -> bool {
        // Hashes have one length, so the comparison does not tell it.
        let hash = |s: &str| Sha256::digest(s.as_bytes());
        hash(&self.0).ct_eq(&hash(presented)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_s_own_example_is_accepted() {
        let secret = HookSecret::from_text("It's a Secret to Everybody");
        let good = "757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(secret.signed_body(b"Hello, World!", good));
        assert!(secret.signed_body(b"Hello, World!", &good.to_uppercase()));
        assert!(!secret.signed_body(b"Hello, World?", good));
        assert!(!secret.signed_body(b"Hello, World!", &good[..32]), "short");
        assert!(!secret.signed_body(b"Hello, World!", ""));
        assert!(!secret.signed_body(b"Hello, World!", "not hex"));
        let other = HookSecret::from_text("another");
        assert!(!other.signed_body(b"Hello, World!", good));
    }

    #[test]
    fn the_example_of_standard_webhooks_is_accepted() {
        let secret = HookSecret::from_text("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw");
        let id = "msg_p5jXN8AQM9LWM0D4loKWxJek";
        let (time, body) = ("1614265330", br#"{"test": 2432232314}"#);
        let good = "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=";
        assert!(secret.signed_message(id, time, body, good));
        let several = format!("v1a,AAAA v1,AAAA {good}");
        assert!(secret.signed_message(id, time, body, &several));
        assert!(!secret.signed_message(id, "1614265331", body, good));
        assert!(!secret.signed_message("msg_x", time, body, good));
        assert!(!secret.signed_message(id, time, b"{}", good));
        assert!(!secret.signed_message(id, time, body, ""));
        assert!(!HookSecret::from_text("plain").signed_message(id, time, body, good));
    }

    #[test]
    fn a_new_secret_fits_every_host() {
        let a = HookSecret::generate().unwrap();
        let key = a.expose().strip_prefix(PREFIX).unwrap();
        assert_eq!(BASE64.decode(key.as_bytes()).unwrap().len(), 32);
        assert!(a.is(a.expose()) && !a.is("") && !a.is(key));
        assert_ne!(a.expose(), HookSecret::generate().unwrap().expose());
        assert!(!format!("{a:?}").contains(key));
    }
}
