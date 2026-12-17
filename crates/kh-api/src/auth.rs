//! First-run setup, login, logout, step-up.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::{HeaderValue, SET_COOKIE};
use axum::response::{IntoResponse, Response};
use kh_secrets::token::{hash_recovery_code, hash_token};
use kh_secrets::{TotpSecret, password};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::ErrorBody;
use crate::session::{self, Authed};
use crate::throttle;
use crate::{ApiError, ApiResult, AppState};

const ISSUER: &str = "Keelhost";
const TOTP_SCOPE: &str = "user-totp";
const SETUP_SCOPE: &str = "bootstrap";
pub(crate) const RECOVERY_CODES: usize = 10;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SetupStatus {
    /// True until the first account exists.
    pub(crate) needed: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupBegin {
    /// Printed by `keel bootstrap-token` on the server.
    pub(crate) token: String,
    pub(crate) username: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TotpEnrollment {
    /// Base32 secret for manual entry.
    pub(crate) secret: String,
    /// `otpauth://` URI for authenticator apps.
    pub(crate) otpauth_uri: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupComplete {
    pub(crate) token: String,
    pub(crate) username: String,
    pub(crate) password: String,
    /// Current code from the authenticator app.
    pub(crate) code: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SetupDone {
    pub(crate) username: String,
    /// Shown once. Each code signs in once in place of a TOTP code.
    pub(crate) recovery_codes: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    pub(crate) username: String,
    pub(crate) password: String,
    /// A TOTP code, or a recovery code (`xxxx-xxxx-xxxx-xxxx`).
    pub(crate) code: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StepUp {
    pub(crate) code: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Me {
    pub(crate) username: String,
    /// Unix time until which step-up is valid, if it is.
    pub(crate) step_up_until: Option<i64>,
    pub(crate) recovery_codes_left: i64,
}

pub(crate) fn valid_username(name: &str) -> ApiResult<()> {
    let ok = (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(ApiError::bad(
            "username must be 1-64 characters: lowercase letters, digits, '.', '_' or '-'",
        ))
    }
}

fn valid_password(pw: &str) -> ApiResult<()> {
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

fn with_cookie(cookie: HeaderValue, body: impl Serialize) -> Response {
    ([(SET_COOKIE, cookie)], Json(body)).into_response()
}

fn me(
    state: &AppState,
    user_id: i64,
    username: String,
    step_up_until: Option<i64>,
) -> ApiResult<Me> {
    Ok(Me {
        username,
        step_up_until,
        recovery_codes_left: state.store.recovery_codes_left(user_id)?,
    })
}

async fn hash_password(pw: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || password::hash(&pw))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from)
}

async fn verify_password(pw: String, phc: String) -> ApiResult<bool> {
    tokio::task::spawn_blocking(move || password::verify(&pw, &phc))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))
}

#[utoipa::path(get, path = "/api/setup", tag = "auth",
    responses((status = 200, body = SetupStatus)))]
pub(crate) async fn setup_status(State(state): State<AppState>) -> ApiResult<Json<SetupStatus>> {
    Ok(Json(SetupStatus {
        needed: state.store.user_count()? == 0,
    }))
}

/// Checks a bootstrap token, throttled like a password.
fn bootstrap(state: &AppState, token: &str) -> ApiResult<(String, kh_store::auth::BootstrapRow)> {
    if state.store.user_count()? > 0 {
        return Err(ApiError::Conflict("setup is already done".into()));
    }
    let now = state.now();
    throttle::check(state, throttle::SETUP_KEY, now)?;
    let hash = hash_token(token.trim());
    match state.store.bootstrap_token(&hash, now)? {
        Some(row) => Ok((hash, row)),
        None => {
            throttle::fail(state, throttle::SETUP_KEY, now)?;
            Err(ApiError::Forbidden(
                "the setup token is wrong or has expired",
            ))
        }
    }
}

#[utoipa::path(post, path = "/api/setup/begin", tag = "auth", request_body = SetupBegin,
    responses((status = 200, body = TotpEnrollment), (status = 403, body = ErrorBody)))]
pub(crate) async fn setup_begin(
    State(state): State<AppState>,
    Json(req): Json<SetupBegin>,
) -> ApiResult<Json<TotpEnrollment>> {
    valid_username(&req.username)?;
    let (hash, _) = bootstrap(&state, &req.token)?;
    let secret = TotpSecret::generate()?;
    let sealed = state.key.seal(SETUP_SCOPE, &hash, secret.as_bytes())?;
    state.store.set_pending_totp(&hash, &sealed)?;
    Ok(Json(TotpEnrollment {
        secret: secret.to_base32().to_string(),
        otpauth_uri: secret.otpauth_uri(ISSUER, &req.username).to_string(),
    }))
}

#[utoipa::path(post, path = "/api/setup/complete", tag = "auth", request_body = SetupComplete,
    responses((status = 200, body = SetupDone, description = "Sets the session cookie"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn setup_complete(
    State(state): State<AppState>,
    Json(req): Json<SetupComplete>,
) -> ApiResult<Response> {
    valid_username(&req.username)?;
    valid_password(&req.password)?;
    let (hash, row) = bootstrap(&state, &req.token)?;
    let sealed = row
        .pending_totp
        .ok_or_else(|| ApiError::bad("start setup first"))?;
    let secret = TotpSecret::from_bytes(&state.key.open(SETUP_SCOPE, &hash, &sealed)?);
    let now = state.now();
    let step = secret
        .verify(&req.code, u64::try_from(now).unwrap_or_default(), 0)
        .ok_or_else(|| {
            ApiError::bad("the authenticator code does not match; check the phone's clock")
        })?;
    let phc = hash_password(req.password).await?;
    let codes = (0..RECOVERY_CODES)
        .map(|_| kh_secrets::Token::recovery_code())
        .collect::<Result<Vec<_>, _>>()?;
    let hashes: Vec<String> = codes
        .iter()
        .map(|c| hash_recovery_code(c.expose()))
        .collect();
    let totp_sealed = state
        .key
        .seal(TOTP_SCOPE, &req.username, secret.as_bytes())?;
    let user_id =
        state
            .store
            .create_first_user(&hash, &req.username, &phc, &totp_sealed, &hashes, now)?;
    state
        .store
        .mark_totp_step(user_id, i64::try_from(step).unwrap_or(i64::MAX))?;
    state.audit(&req.username, "setup.complete", &req.username, "")?;
    let cookie = session::start(&state, user_id)?;
    let done = SetupDone {
        username: req.username,
        recovery_codes: codes.iter().map(|c| c.expose().to_owned()).collect(),
    };
    Ok(with_cookie(cookie, done))
}

/// Checks a TOTP code (or, if allowed, a recovery code) for a user.
fn second_factor(
    state: &AppState,
    user: &kh_store::auth::UserRow,
    code: &str,
    recovery: bool,
) -> ApiResult<bool> {
    let now = state.now();
    let code = code.trim();
    if recovery && code.len() > 8 {
        return Ok(state
            .store
            .use_recovery_code(user.id, &hash_recovery_code(code), now)?);
    }
    let secret = TotpSecret::from_bytes(&state.key.open(
        TOTP_SCOPE,
        &user.username,
        &user.totp_sealed,
    )?);
    let last = u64::try_from(user.totp_last_step).unwrap_or_default();
    match secret.verify(code, u64::try_from(now).unwrap_or_default(), last) {
        // The store re-checks, so two concurrent uses of one code cannot both pass.
        Some(step) => Ok(state
            .store
            .mark_totp_step(user.id, i64::try_from(step).unwrap_or(i64::MAX))?),
        None => Ok(false),
    }
}

#[utoipa::path(post, path = "/api/auth/login", tag = "auth", request_body = Login,
    responses((status = 200, body = Me, description = "Sets the session cookie"),
        (status = 401, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(crate) async fn login(
    State(state): State<AppState>,
    Json(req): Json<Login>,
) -> ApiResult<Response> {
    let key = throttle::user_key(&req.username);
    let now = state.now();
    throttle::check(&state, &key, now)?;
    let user = state
        .store
        .user_by_name(&req.username.to_ascii_lowercase())?;
    // Unknown users cost the same Argon2 time as known ones.
    let phc = user.as_ref().map_or_else(
        || password::dummy_hash().to_owned(),
        |u| u.password_hash.clone(),
    );
    let password_ok = verify_password(req.password, phc).await?;
    let user = match user {
        Some(u) if password_ok && second_factor(&state, &u, &req.code, true)? => u,
        _ => {
            throttle::fail(&state, &key, now)?;
            let who: String = req.username.chars().take(64).collect();
            state.audit(&who, "login.failed", "", "")?;
            return Err(ApiError::InvalidCredentials);
        }
    };
    throttle::clear(&state, &key)?;
    state.store.purge_expired(now, session::IDLE_SECS)?;
    state.audit(&user.username, "login", "", "")?;
    let cookie = session::start(&state, user.id)?;
    let body = me(
        &state,
        user.id,
        user.username,
        Some(now + session::STEP_UP_SECS),
    )?;
    Ok(with_cookie(cookie, body))
}

#[utoipa::path(post, path = "/api/auth/logout", tag = "auth",
    responses((status = 204, description = "Clears the session cookie")))]
pub(crate) async fn logout(State(state): State<AppState>, auth: Authed) -> ApiResult<Response> {
    state.store.delete_session(&auth.token_hash)?;
    state.audit(&auth.username, "logout", "", "")?;
    Ok((
        StatusCode::NO_CONTENT,
        [(SET_COOKIE, session::clear_cookie())],
    )
        .into_response())
}

#[utoipa::path(get, path = "/api/auth/me", tag = "auth",
    responses((status = 200, body = Me), (status = 401, body = ErrorBody)))]
pub(crate) async fn whoami(State(state): State<AppState>, auth: Authed) -> ApiResult<Json<Me>> {
    let until = auth.step_up_until().filter(|t| *t > state.now());
    Ok(Json(me(&state, auth.user_id, auth.username, until)?))
}

#[utoipa::path(post, path = "/api/auth/step-up", tag = "auth", request_body = StepUp,
    responses((status = 200, body = Me), (status = 401, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(crate) async fn step_up(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<StepUp>,
) -> ApiResult<Json<Me>> {
    let key = format!("step-up:{}", auth.user_id);
    let now = state.now();
    throttle::check(&state, &key, now)?;
    let user = state
        .store
        .user_by_id(auth.user_id)?
        .ok_or(ApiError::Unauthenticated)?;
    if !second_factor(&state, &user, &req.code, false)? {
        throttle::fail(&state, &key, now)?;
        return Err(ApiError::InvalidCredentials);
    }
    throttle::clear(&state, &key)?;
    state.store.mark_step_up(&auth.token_hash, now)?;
    state.audit(&auth.username, "step_up", "", "")?;
    Ok(Json(me(
        &state,
        auth.user_id,
        auth.username,
        Some(now + session::STEP_UP_SECS),
    )?))
}
