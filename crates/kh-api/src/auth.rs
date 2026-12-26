//! Login, logout and step-up.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::SET_COOKIE;
use axum::response::{IntoResponse, Response};
use kh_secrets::password;
use kh_store::auth::{Factor, UserRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::challenges::Purpose;
use crate::credentials::{Proof, verify_password};
use crate::error::ErrorBody;
use crate::passkeys::{self, HostName, PasskeyAnswer};
use crate::session::{self, Authed, Browser};
use crate::throttle;
use crate::{ApiError, ApiResult, AppState};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    pub(crate) username: String,
    pub(crate) password: String,
    /// A TOTP code, or a recovery code (`xxxx-xxxx-xxxx-xxxx`).
    pub(crate) code: Option<String>,
    /// In place of a code: the answer to `/api/auth/login/passkey`.
    pub(crate) passkey: Option<PasskeyAnswer>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StepUp {
    pub(crate) code: Option<String>,
    /// In place of a code: the answer to `/api/auth/step-up/passkey`.
    pub(crate) passkey: Option<PasskeyAnswer>,
}

/// The second factor a session was started with.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignedInWith {
    Authenticator,
    RecoveryCode,
    Passkey,
}

impl From<Factor> for SignedInWith {
    fn from(f: Factor) -> Self {
        match f {
            Factor::Authenticator => SignedInWith::Authenticator,
            Factor::RecoveryCode => SignedInWith::RecoveryCode,
            Factor::Passkey => SignedInWith::Passkey,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Me {
    pub(crate) username: String,
    /// Unix time until which step-up is valid, if it is.
    pub(crate) step_up_until: Option<i64>,
    pub(crate) recovery_codes_left: i64,
    pub(crate) signed_in_with: SignedInWith,
    /// True if one of the account's passkeys works at this address.
    pub(crate) passkey_works_here: bool,
}

/// What `me` needs to know about a session.
struct Signed<'a> {
    user_id: i64,
    username: String,
    with: Factor,
    host: &'a HostName,
}

fn me(state: &AppState, s: Signed<'_>, step_up_until: Option<i64>) -> ApiResult<Me> {
    Ok(Me {
        username: s.username,
        step_up_until,
        recovery_codes_left: state.store.recovery_codes_left(s.user_id)?,
        signed_in_with: s.with.into(),
        passkey_works_here: passkeys::usable_at(state, s.user_id, s.host)?,
    })
}

/// The account, if the password and the second factor are both right.
async fn check_login(
    state: &AppState,
    user: Option<UserRow>,
    password: String,
    proof: Proof,
) -> ApiResult<Option<(UserRow, Factor)>> {
    // Unknown users cost the same Argon2 time as known ones.
    let phc = user.as_ref().map_or_else(
        || password::dummy_hash().to_owned(),
        |u| u.password_hash.clone(),
    );
    let password_ok = verify_password(password, phc).await?;
    let Some(user) = user.filter(|_| password_ok) else {
        return Ok(None);
    };
    let factor = proof.check(state, &user, true)?;
    Ok(factor.map(|f| (user, f)))
}

#[utoipa::path(post, path = "/api/auth/login", tag = "auth", request_body = Login,
    responses((status = 200, body = Me, description = "Sets the session cookie"),
        (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 429, body = ErrorBody)))]
pub(crate) async fn login(
    State(state): State<AppState>,
    host: HostName,
    browser: Browser,
    Json(req): Json<Login>,
) -> ApiResult<Response> {
    let proof = Proof::read(&state, req.code, req.passkey, &Purpose::SignIn)?;
    let key = throttle::user_key(&req.username);
    let now = state.now();
    throttle::check(&state, &key, now)?;
    let user = state
        .store
        .user_by_name(&req.username.to_ascii_lowercase())?;
    let Some((user, with)) = check_login(&state, user, req.password, proof).await? else {
        throttle::fail(&state, &key, now)?;
        let who: String = req.username.chars().take(64).collect();
        state.audit(&who, "auth.login_failed", "", "")?;
        return Err(ApiError::InvalidCredentials);
    };
    throttle::clear(&state, &key)?;
    state.store.purge_expired(now, session::IDLE_SECS)?;
    state.audit(&user.username, "auth.login", "", with.as_str())?;
    if with == Factor::RecoveryCode {
        state.tell_owner("Someone signed in with a recovery code.".into());
    }
    let cookie = session::start(&state, user.id, with, &browser)?;
    let signed = Signed {
        user_id: user.id,
        username: user.username,
        with,
        host: &host,
    };
    let body = me(&state, signed, Some(now + session::STEP_UP_SECS))?;
    Ok(session::with_cookie(cookie, body))
}

#[utoipa::path(post, path = "/api/auth/logout", tag = "auth",
    responses((status = 204, description = "Clears the session cookie")))]
pub(crate) async fn logout(State(state): State<AppState>, auth: Authed) -> ApiResult<Response> {
    state.store.delete_session(&auth.token_hash)?;
    state.audit(&auth.username, "auth.logout", "", "")?;
    Ok((
        StatusCode::NO_CONTENT,
        [(SET_COOKIE, session::clear_cookie())],
    )
        .into_response())
}

#[utoipa::path(get, path = "/api/auth/me", tag = "auth",
    responses((status = 200, body = Me), (status = 401, body = ErrorBody)))]
pub(crate) async fn whoami(
    State(state): State<AppState>,
    auth: Authed,
    host: HostName,
) -> ApiResult<Json<Me>> {
    let until = auth.step_up_until().filter(|t| *t > state.now());
    let signed = Signed {
        user_id: auth.user_id,
        username: auth.username,
        with: auth.signed_in_with,
        host: &host,
    };
    Ok(Json(me(&state, signed, until)?))
}

#[utoipa::path(post, path = "/api/auth/step-up", tag = "auth", request_body = StepUp,
    responses((status = 200, body = Me), (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(crate) async fn step_up(
    State(state): State<AppState>,
    auth: Authed,
    host: HostName,
    Json(req): Json<StepUp>,
) -> ApiResult<Json<Me>> {
    let purpose = Purpose::StepUp(auth.token_hash.clone());
    let proof = Proof::read(&state, req.code, req.passkey, &purpose)?;
    let key = format!("step-up:{}", auth.user_id);
    let now = state.now();
    throttle::check(&state, &key, now)?;
    let user = state
        .store
        .user_by_id(auth.user_id)?
        .ok_or(ApiError::Unauthenticated)?;
    let Some(with) = proof.check(&state, &user, false)? else {
        throttle::fail(&state, &key, now)?;
        state.audit(&auth.username, "auth.step_up_failed", "", "")?;
        return Err(ApiError::InvalidCredentials);
    };
    throttle::clear(&state, &key)?;
    state.store.mark_step_up(&auth.token_hash, now)?;
    state.audit(&auth.username, "auth.step_up", "", with.as_str())?;
    let signed = Signed {
        user_id: auth.user_id,
        username: auth.username,
        with: auth.signed_in_with,
        host: &host,
    };
    Ok(Json(me(&state, signed, Some(now + session::STEP_UP_SECS))?))
}
