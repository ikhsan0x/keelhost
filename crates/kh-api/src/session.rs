//! Session cookies and the [`Authed`] extractor.

use axum::Json;
use axum::extract::FromRequestParts;
use axum::http::header::{COOKIE, HeaderValue, SET_COOKIE, USER_AGENT};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use kh_policy::token::TokenDenied;
use kh_secrets::Token;
use kh_secrets::token::hash_token;
use kh_store::auth::{Factor, NewSession};
use serde::Serialize;

use crate::access::bearer;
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

/// A signed-in user, extracted from the session cookie. A request with an
/// API token is refused, also when it carries a cookie; endpoints that are
/// open to tokens take [`crate::access::Caller`] instead.
#[derive(Debug, Clone)]
pub(crate) struct Authed {
    pub(crate) user_id: i64,
    pub(crate) username: String,
    pub(crate) token_hash: String,
    /// The session's id in the API.
    pub(crate) session_id: String,
    pub(crate) step_up_at: Option<i64>,
    pub(crate) signed_in_with: Factor,
}

impl Authed {
    pub(crate) fn step_up_until(&self) -> Option<i64> {
        self.step_up_at.map(|t| t + STEP_UP_SECS)
    }

    /// Medium- and High-risk actions need a TOTP code or a passkey from the
    /// last five minutes. A passkey signature over the exact High-risk
    /// operation, checked by the helper, is not built yet (ADR-0021).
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

pub(crate) fn with_cookie(cookie: HeaderValue, body: impl Serialize) -> Response {
    ([(SET_COOKIE, cookie)], Json(body)).into_response()
}

/// Browser and system from `User-Agent`, such as `Firefox on Windows`, so
/// the owner can tell their sessions apart. Only names from these lists are
/// kept, never the header itself, which the client chooses freely.
pub(crate) struct Browser(pub(crate) String);

fn describe_browser(agent: &str) -> String {
    // Order matters: most browsers also claim to be Chrome and Safari.
    const BROWSERS: [(&str, &str); 7] = [
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ];
    const SYSTEMS: [(&str, &str); 7] = [
        ("Android", "Android"),
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Windows", "Windows"),
        ("CrOS", "ChromeOS"),
        ("Mac OS X", "macOS"),
        ("Linux", "Linux"),
    ];
    let find = |list: &[(&str, &'static str)]| {
        let hit = list.iter().find(|(mark, _)| agent.contains(mark));
        hit.map(|(_, name)| *name)
    };
    match (find(&BROWSERS), find(&SYSTEMS)) {
        (Some(browser), Some(system)) => format!("{browser} on {system}"),
        (Some(name), None) | (None, Some(name)) => name.to_owned(),
        (None, None) => "Unknown browser".to_owned(),
    }
}

impl FromRequestParts<AppState> for Browser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Self::Rejection> {
        let agent = parts.headers.get(USER_AGENT).and_then(|v| v.to_str().ok());
        Ok(Self(describe_browser(agent.unwrap_or_default())))
    }
}

/// Starts a new session (a fresh token every time) and returns its cookie.
pub(crate) fn start(
    state: &AppState,
    user_id: i64,
    signed_in_with: Factor,
    browser: &Browser,
) -> ApiResult<HeaderValue> {
    let now = state.now();
    let token = Token::generate()?;
    let new = NewSession {
        token_hash: &token.hash(),
        user_id,
        signed_in_with,
        browser: &browser.0,
        expires_at: now + ABSOLUTE_SECS,
    };
    state.store.create_session(&new, now)?;
    set_cookie(&token)
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        if bearer(&parts.headers).is_some() {
            return Err(TokenDenied::NotForTokens.into());
        }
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
            session_id: row.public_id,
            step_up_at: row.step_up_at,
            signed_in_with: row.signed_in_with,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_named_from_a_fixed_list() {
        for (agent, name) in [
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0",
                "Edge on Windows",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Safari/605.1.15",
                "Safari on macOS",
            ),
            (
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0",
                "Firefox on Linux",
            ),
            ("<script>alert(1)</script>", "Unknown browser"),
            ("", "Unknown browser"),
        ] {
            assert_eq!(describe_browser(agent), name);
        }
    }
}
