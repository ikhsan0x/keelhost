//! Creating the first account, and resetting it after `keel recover`. Both
//! start from a one-time token printed on the server, and both end with a
//! new password, a confirmed authenticator and fresh recovery codes.

use axum::Json;
use axum::extract::State;
use axum::response::Response;
use kh_secrets::TotpSecret;
use kh_secrets::token::hash_token;
use kh_store::account::AccountReset;
use kh_store::auth::{BootstrapRow, Factor};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::credentials::{
    TotpEnrollment, confirm_totp, hash_password, new_recovery_codes, seal_totp, valid_password,
};
use crate::error::ErrorBody;
use crate::passkeys::HostName;
use crate::session::{self, Browser};
use crate::throttle;
use crate::{ApiError, ApiResult, AppState};

const SETUP_SCOPE: &str = "bootstrap";

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SetupStatus {
    /// True until the first account exists.
    pub(crate) needed: bool,
    /// True if a passkey can be used to sign in at this address.
    pub(crate) passkeys: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupBegin {
    /// Printed by `keel bootstrap-token` on the server.
    pub(crate) token: String,
    pub(crate) username: String,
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
pub(crate) struct RecoverBegin {
    /// Printed by `keel recover` on the server.
    pub(crate) token: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RecoverBegun {
    /// The account that will be reset.
    pub(crate) username: String,
    pub(crate) enrollment: TotpEnrollment,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoverComplete {
    pub(crate) token: String,
    /// The new password.
    pub(crate) password: String,
    /// Current code from the new authenticator.
    pub(crate) code: String,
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

#[utoipa::path(get, path = "/api/setup", tag = "auth",
    responses((status = 200, body = SetupStatus)))]
pub(crate) async fn setup_status(
    State(state): State<AppState>,
    host: HostName,
) -> ApiResult<Json<SetupStatus>> {
    Ok(Json(SetupStatus {
        needed: state.store.user_count()? == 0,
        passkeys: match host.0 {
            Some(host) => state.store.has_passkey_for(&host)?,
            None => false,
        },
    }))
}

/// Checks a bootstrap token, throttled like a password.
fn bootstrap(state: &AppState, token: &str) -> ApiResult<(String, BootstrapRow)> {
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

/// Checks a `keel recover` token. Not throttled: 256 random bits cannot be
/// guessed, and a lock would let anyone who reaches the panel keep the
/// owner from getting back in.
fn recovery(state: &AppState, token: &str) -> ApiResult<(String, BootstrapRow)> {
    let hash = hash_token(token.trim());
    let row = state.store.recovery_token(&hash, state.now())?;
    row.map(|row| (hash, row)).ok_or(ApiError::Forbidden(
        "the recovery token is wrong or has expired",
    ))
}

/// Makes a secret for a new authenticator and keeps it with the token.
fn enroll(state: &AppState, token_hash: &str, username: &str) -> ApiResult<TotpEnrollment> {
    let secret = TotpSecret::generate()?;
    let sealed = state.key.seal(SETUP_SCOPE, token_hash, secret.as_bytes())?;
    state.store.set_pending_totp(token_hash, &sealed)?;
    Ok(TotpEnrollment::new(&secret, username))
}

/// Everything a new or reset account needs, checked and ready to store.
struct NewCredentials {
    password_hash: String,
    totp_sealed: Vec<u8>,
    totp_step: i64,
    recovery_codes: Vec<String>,
    recovery_hashes: Vec<String>,
}

async fn new_credentials(
    state: &AppState,
    (token_hash, row): (&str, BootstrapRow),
    username: &str,
    password: String,
    code: &str,
) -> ApiResult<NewCredentials> {
    let sealed = row
        .pending_totp
        .ok_or_else(|| ApiError::bad("start setup first"))?;
    let secret = TotpSecret::from_bytes(&state.key.open(SETUP_SCOPE, token_hash, &sealed)?);
    let totp_step = confirm_totp(state, &secret, code)?;
    let password_hash = hash_password(password).await?;
    let (recovery_codes, recovery_hashes) = new_recovery_codes()?;
    Ok(NewCredentials {
        password_hash,
        totp_sealed: seal_totp(state, username, &secret)?,
        totp_step,
        recovery_codes,
        recovery_hashes,
    })
}

#[utoipa::path(post, path = "/api/setup/begin", tag = "auth", request_body = SetupBegin,
    responses((status = 200, body = TotpEnrollment), (status = 403, body = ErrorBody)))]
pub(crate) async fn setup_begin(
    State(state): State<AppState>,
    Json(req): Json<SetupBegin>,
) -> ApiResult<Json<TotpEnrollment>> {
    valid_username(&req.username)?;
    let (hash, _) = bootstrap(&state, &req.token)?;
    Ok(Json(enroll(&state, &hash, &req.username)?))
}

#[utoipa::path(post, path = "/api/setup/complete", tag = "auth", request_body = SetupComplete,
    responses((status = 200, body = SetupDone, description = "Sets the session cookie"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn setup_complete(
    State(state): State<AppState>,
    browser: Browser,
    Json(req): Json<SetupComplete>,
) -> ApiResult<Response> {
    valid_username(&req.username)?;
    valid_password(&req.password)?;
    let (hash, row) = bootstrap(&state, &req.token)?;
    let new = new_credentials(&state, (&hash, row), &req.username, req.password, &req.code).await?;
    let user_id = state.store.create_first_user(
        &hash,
        &req.username,
        &new.password_hash,
        &new.totp_sealed,
        &new.recovery_hashes,
        state.now(),
    )?;
    state.store.mark_totp_step(user_id, new.totp_step)?;
    state.audit(&req.username, "setup.complete", &req.username, "")?;
    let cookie = session::start(&state, user_id, Factor::Authenticator, &browser)?;
    let done = SetupDone {
        username: req.username,
        recovery_codes: new.recovery_codes,
    };
    Ok(session::with_cookie(cookie, done))
}

/// Starts resetting the account with a token from `keel recover`.
#[utoipa::path(post, path = "/api/recover/begin", tag = "auth", request_body = RecoverBegin,
    responses((status = 200, body = RecoverBegun), (status = 403, body = ErrorBody)))]
pub(crate) async fn recover_begin(
    State(state): State<AppState>,
    Json(req): Json<RecoverBegin>,
) -> ApiResult<Json<RecoverBegun>> {
    let (hash, _) = recovery(&state, &req.token)?;
    let (_, username) = state.store.owner()?.ok_or(ApiError::NotFound)?;
    let enrollment = enroll(&state, &hash, &username)?;
    Ok(Json(RecoverBegun {
        username,
        enrollment,
    }))
}

/// Replaces the password, the authenticator and the recovery codes, and
/// removes every passkey and session.
#[utoipa::path(post, path = "/api/recover/complete", tag = "auth", request_body = RecoverComplete,
    responses((status = 200, body = SetupDone, description = "Sets the session cookie"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn recover_complete(
    State(state): State<AppState>,
    browser: Browser,
    Json(req): Json<RecoverComplete>,
) -> ApiResult<Response> {
    valid_password(&req.password)?;
    let (hash, row) = recovery(&state, &req.token)?;
    let (user_id, username) = state.store.owner()?.ok_or(ApiError::NotFound)?;
    let new = new_credentials(&state, (&hash, row), &username, req.password, &req.code).await?;
    let reset = AccountReset {
        token_hash: &hash,
        password_hash: &new.password_hash,
        totp_sealed: &new.totp_sealed,
        totp_step: new.totp_step,
        recovery_hashes: &new.recovery_hashes,
    };
    state.store.reset_account(user_id, &reset, state.now())?;
    state.audit(&username, "auth.recovery_done", &username, "")?;
    state.tell_owner("The account was reset with keel recover.".into());
    let cookie = session::start(&state, user_id, Factor::Authenticator, &browser)?;
    let done = SetupDone {
        username,
        recovery_codes: new.recovery_codes,
    };
    Ok(session::with_cookie(cookie, done))
}
