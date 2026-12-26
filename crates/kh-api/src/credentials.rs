//! Making and checking the account's credentials, shared by setup,
//! sign-in, recovery and the account settings.

use kh_secrets::token::hash_recovery_code;
use kh_secrets::{Token, TotpSecret, password};
use kh_store::auth::{Factor, UserRow};
use serde::Serialize;
use utoipa::ToSchema;

use crate::challenges::Purpose;
use crate::passkeys::{self, PasskeyAnswer};
use crate::{ApiError, ApiResult, AppState};

const ISSUER: &str = "Keelhost";
const TOTP_SCOPE: &str = "user-totp";
pub(crate) const RECOVERY_CODES: usize = 10;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TotpEnrollment {
    /// Base32 secret for manual entry.
    pub(crate) secret: String,
    /// `otpauth://` URI for authenticator apps, shown as a QR code.
    pub(crate) otpauth_uri: String,
}

impl TotpEnrollment {
    pub(crate) fn new(secret: &TotpSecret, username: &str) -> Self {
        Self {
            secret: secret.to_base32().to_string(),
            otpauth_uri: secret.otpauth_uri(ISSUER, username).to_string(),
        }
    }
}

pub(crate) fn valid_password(pw: &str) -> ApiResult<()> {
    let n = pw.chars().count();
    if (password::MIN_PASSWORD_LEN..=password::MAX_PASSWORD_LEN).contains(&n) {
        Ok(())
    } else {
        Err(ApiError::bad(format!(
            "password must be {} to {} characters",
            password::MIN_PASSWORD_LEN,
            password::MAX_PASSWORD_LEN
        )))
    }
}

pub(crate) async fn hash_password(pw: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || password::hash(&pw))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from)
}

pub(crate) async fn verify_password(pw: String, phc: String) -> ApiResult<bool> {
    tokio::task::spawn_blocking(move || password::verify(&pw, &phc))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))
}

pub(crate) fn seal_totp(
    state: &AppState,
    username: &str,
    secret: &TotpSecret,
) -> ApiResult<Vec<u8>> {
    Ok(state.key.seal(TOTP_SCOPE, username, secret.as_bytes())?)
}

/// Checks the first code of a new authenticator and returns its step.
pub(crate) fn confirm_totp(state: &AppState, secret: &TotpSecret, code: &str) -> ApiResult<i64> {
    let now = u64::try_from(state.now()).unwrap_or_default();
    let step = secret.verify(code, now, 0).ok_or_else(|| {
        ApiError::bad("the authenticator code does not match; check the phone's clock")
    })?;
    Ok(i64::try_from(step).unwrap_or(i64::MAX))
}

/// Fresh recovery codes: what to show once, and the hashes to store.
pub(crate) fn new_recovery_codes() -> ApiResult<(Vec<String>, Vec<String>)> {
    let codes = (0..RECOVERY_CODES)
        .map(|_| Token::recovery_code())
        .collect::<Result<Vec<_>, _>>()?;
    let hashes = codes.iter().map(|c| hash_recovery_code(c.expose()));
    let shown = codes.iter().map(|c| c.expose().to_owned());
    Ok((shown.collect(), hashes.collect()))
}

/// The second factor sent with a sign-in or step-up: a code or a signed
/// passkey answer, never both.
pub(crate) enum Proof {
    Code(String),
    Passkey(Box<passkeys::Claimed>),
}

impl Proof {
    /// Takes the factor out of a request. A passkey's challenge is spent
    /// here, whatever is wrong with the rest of the request.
    pub(crate) fn read(
        state: &AppState,
        code: Option<String>,
        passkey: Option<PasskeyAnswer>,
        purpose: &Purpose,
    ) -> ApiResult<Self> {
        match (code, passkey) {
            (Some(code), None) => Ok(Proof::Code(code)),
            (None, Some(answer)) => Ok(Proof::Passkey(Box::new(passkeys::claim(
                state, answer, purpose,
            )))),
            _ => Err(ApiError::bad("send either a code or a passkey answer")),
        }
    }

    /// The factor this proves for `user`, or `None` if it proves nothing.
    /// Recovery codes only count when `recovery` is set.
    pub(crate) fn check(
        self,
        state: &AppState,
        user: &UserRow,
        recovery: bool,
    ) -> ApiResult<Option<Factor>> {
        let (ok, factor) = match self {
            Proof::Passkey(claimed) => (claimed.check(state, user)?, Factor::Passkey),
            Proof::Code(code) => {
                let code = code.trim();
                if recovery && code.len() > 8 {
                    let hash = hash_recovery_code(code);
                    let used = state.store.use_recovery_code(user.id, &hash, state.now())?;
                    (used, Factor::RecoveryCode)
                } else {
                    (check_totp(state, user, code)?, Factor::Authenticator)
                }
            }
        };
        Ok(ok.then_some(factor))
    }
}

fn check_totp(state: &AppState, user: &UserRow, code: &str) -> ApiResult<bool> {
    let sealed = &user.totp_sealed;
    let secret = TotpSecret::from_bytes(&state.key.open(TOTP_SCOPE, &user.username, sealed)?);
    let now = u64::try_from(state.now()).unwrap_or_default();
    let last = u64::try_from(user.totp_last_step).unwrap_or_default();
    match secret.verify(code, now, last) {
        // The store re-checks, so two concurrent uses of one code cannot both pass.
        Some(step) => Ok(state
            .store
            .mark_totp_step(user.id, i64::try_from(step).unwrap_or(i64::MAX))?),
        None => Ok(false),
    }
}
