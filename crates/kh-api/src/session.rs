//! Session cookies and the [`Authed`] extractor.

use axum::extract::FromRequestParts;
use axum::http::header::{COOKIE, HeaderValue};
use axum::http::request::Parts;
use kh_secrets::Token;
use kh_secrets::token::hash_token;

use crate::{ApiError, ApiResult, AppState};

/// `__Host-` cookies must be Secure, have Path=/ and no Domain, so a
/// sibling subdomain cannot set or overwrite them.
pub const COOKIE_NAME: &str = "__Host-kh_session";
pub const IDLE_SECS: i64 = 30 * 60;
pub(crate) const ABSOLUTE_SECS: i64 = 12 * 60 * 60;
pub const STEP_UP_SECS: i64 = 5 * 60;
/// `last_seen` is only rewritten when it is older than this, to keep
/// reads from turning into writes.
const TOUCH_EVERY: i64 = 60;

/// A signed-in user, extracted from the session cookie.
#[derive(Debug, Clone)]
pub(crate) struct Authed {
    pub(crate) user_id: i64,
    pub(crate) username: String,
    pub(crate) token_hash: String,
    pub(crate) step_up_at: Option<i64>,
}

impl Authed {
    pub(crate) fn step_up_until(&self) -> Option<i64> {
        self.step_up_at.map(|t| t + STEP_UP_SECS)
    }

    /// Medium- and High-risk actions need a TOTP code from the last five
    /// minutes (passkeys replace this for High risk in phase 4).
    pub(crate) fn require_step_up(&self, now: i64) -> ApiResult<()> {
        match self.step_up_until() {
            Some(until) if until > now => Ok(()),
            _ => Err(ApiError::StepUpRequired),
        }
    }

    /// Applies kh-policy's approval rule for a risk level.
    pub(crate) fn require(&self, risk: kh_core::RiskLevel, now: i64) -> ApiResult<()> {
        use kh_policy::ApprovalRequirement as A;
        match kh_policy::required_approval(risk) {
            A::None | A::Confirm => Ok(()),
            A::StepUp | A::Passkey => self.require_step_up(now),
        }
    }
}

/// The session token from a `Cookie` header, if present.
pub(crate) fn cookie_token(parts: &Parts) -> Option<String> {
    parts
        .headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.to_owned())
}

pub(crate) fn set_cookie(token: &Token) -> ApiResult<HeaderValue> {
    let value = format!(
        "{COOKIE_NAME}={}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={ABSOLUTE_SECS}",
        token.expose()
    );
    HeaderValue::from_str(&value).map_err(|e| ApiError::Internal(e.to_string()))
}

pub(crate) fn clear_cookie() -> HeaderValue {
    HeaderValue::from_static(
        "__Host-kh_session=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0",
    )
}

/// Starts a new session (a fresh token every time) and returns its cookie.
pub(crate) fn start(state: &AppState, user_id: i64) -> ApiResult<HeaderValue> {
    let now = state.now();
    let token = Token::generate()?;
    state
        .store
        .create_session(&token.hash(), user_id, now, now + ABSOLUTE_SECS)?;
    set_cookie(&token)
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        let token = cookie_token(parts).ok_or(ApiError::Unauthenticated)?;
        let hash = hash_token(&token);
        let row = state
            .store
            .session(&hash)?
            .ok_or(ApiError::Unauthenticated)?;
        let now = state.now();
        if row.expires_at <= now || row.last_seen + IDLE_SECS <= now {
            state.store.delete_session(&hash)?;
            return Err(ApiError::Unauthenticated);
        }
        if now - row.last_seen >= TOUCH_EVERY {
            state.store.touch_session(&hash, now)?;
        }
        Ok(Authed {
            user_id: row.user_id,
            username: row.username,
            token_hash: hash,
            step_up_at: row.step_up_at,
        })
    }
}
