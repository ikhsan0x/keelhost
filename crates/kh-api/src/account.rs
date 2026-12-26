//! The signed-in owner's account: what protects it, and changing that.
//! Every change needs a fresh second factor, is written to the audit log
//! and is announced through the alert webhook.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::RiskLevel;
use kh_secrets::TotpSecret;
use kh_store::auth::{SessionRow, UserRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::SignedInWith;
use crate::credentials::{
    TotpEnrollment, confirm_totp, hash_password, new_recovery_codes, seal_totp, valid_password,
    verify_password,
};
use crate::error::ErrorBody;
use crate::passkeys::{HostName, PasskeyView};
use crate::session::{self, Authed};
use crate::throttle;
use crate::{ApiError, ApiResult, AppState};

const ENROLLMENT_SCOPE: &str = "totp-enrollment";
/// How long a new authenticator may wait for its first code.
const ENROLLMENT_SECS: i64 = 10 * 60;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SessionView {
    pub(crate) id: String,
    /// Browser and system, such as `Firefox on Windows`.
    pub(crate) browser: String,
    pub(crate) signed_in_with: SignedInWith,
    pub(crate) created_at: i64,
    pub(crate) last_seen: i64,
    /// True for the session that asked.
    pub(crate) current: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AccountView {
    pub(crate) username: String,
    pub(crate) password_changed_at: i64,
    pub(crate) authenticator_changed_at: i64,
    pub(crate) recovery_codes_left: i64,
    pub(crate) passkeys: Vec<PasskeyView>,
    pub(crate) sessions: Vec<SessionView>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasswordChange {
    pub(crate) current_password: String,
    pub(crate) new_password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthenticatorCode {
    /// Current code from the new authenticator.
    pub(crate) code: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RecoveryCodes {
    /// Shown once. The earlier codes stop working.
    pub(crate) recovery_codes: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SessionsEnded {
    pub(crate) ended: usize,
}

fn user(state: &AppState, auth: &Authed) -> ApiResult<UserRow> {
    state
        .store
        .user_by_id(auth.user_id)?
        .ok_or(ApiError::Unauthenticated)
}

#[utoipa::path(get, path = "/api/account", tag = "account",
    responses((status = 200, body = AccountView), (status = 401, body = ErrorBody)))]
pub(crate) async fn get_account(
    State(state): State<AppState>,
    auth: Authed,
    host: HostName,
) -> ApiResult<Json<AccountView>> {
    let user = user(&state, &auth)?;
    let now = state.now();
    let passkeys = state.store.passkeys(user.id)?;
    let active = |s: &SessionRow| s.expires_at > now && s.last_seen + session::IDLE_SECS > now;
    let sessions = state.store.sessions(user.id)?;
    Ok(Json(AccountView {
        recovery_codes_left: state.store.recovery_codes_left(user.id)?,
        username: user.username,
        password_changed_at: user.password_changed_at,
        authenticator_changed_at: user.totp_changed_at,
        passkeys: passkeys
            .into_iter()
            .map(|p| PasskeyView::new(p, &host))
            .collect(),
        sessions: sessions
            .into_iter()
            .filter(active)
            .map(|s| SessionView {
                current: s.public_id == auth.session_id,
                id: s.public_id,
                browser: s.browser,
                signed_in_with: s.signed_in_with.into(),
                created_at: s.created_at,
                last_seen: s.last_seen,
            })
            .collect(),
    }))
}

/// Also ends every other session.
#[utoipa::path(put, path = "/api/account/password", tag = "account", request_body = PasswordChange,
    responses((status = 204), (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 429, body = ErrorBody)))]
pub(crate) async fn change_password(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<PasswordChange>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    valid_password(&req.new_password)?;
    if req.new_password == req.current_password {
        return Err(ApiError::bad("the new password is the same as the old one"));
    }
    let key = format!("password:{}", auth.user_id);
    let now = state.now();
    throttle::check(&state, &key, now)?;
    let user = user(&state, &auth)?;
    if !verify_password(req.current_password, user.password_hash).await? {
        throttle::fail(&state, &key, now)?;
        return Err(ApiError::bad("the current password is wrong"));
    }
    throttle::clear(&state, &key)?;
    let hash = hash_password(req.new_password).await?;
    state
        .store
        .change_password(user.id, &hash, &auth.token_hash, now)?;
    state.audit(&auth.username, "auth.password_change", "", "")?;
    state.tell_owner("The password was changed.".into());
    Ok(StatusCode::NO_CONTENT)
}

/// Makes a secret for a new authenticator. The current one keeps working
/// until the new one is confirmed with a code.
#[utoipa::path(post, path = "/api/account/authenticator", tag = "account",
    responses((status = 200, body = TotpEnrollment),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn begin_authenticator(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<TotpEnrollment>> {
    let now = state.now();
    auth.require(RiskLevel::High, now)?;
    let secret = TotpSecret::generate()?;
    let sealed = state
        .key
        .seal(ENROLLMENT_SCOPE, &auth.token_hash, secret.as_bytes())?;
    state.store.start_totp_enrollment(
        auth.user_id,
        &auth.token_hash,
        &sealed,
        now + ENROLLMENT_SECS,
    )?;
    Ok(Json(TotpEnrollment::new(&secret, &auth.username)))
}

/// Switches to the new authenticator and ends every other session.
#[utoipa::path(put, path = "/api/account/authenticator", tag = "account",
    request_body = AuthenticatorCode,
    responses((status = 204), (status = 400, body = ErrorBody)))]
pub(crate) async fn confirm_authenticator(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<AuthenticatorCode>,
) -> ApiResult<StatusCode> {
    // Step-up was checked when this session got the secret; scanning it may
    // take longer than step-up lasts.
    let now = state.now();
    let sealed = state
        .store
        .totp_enrollment(auth.user_id, &auth.token_hash, now)?
        .ok_or_else(|| {
            ApiError::bad("start again: the new authenticator was not confirmed in time")
        })?;
    let secret = TotpSecret::from_bytes(&state.key.open(
        ENROLLMENT_SCOPE,
        &auth.token_hash,
        &sealed,
    )?);
    let step = confirm_totp(&state, &secret, &req.code)?;
    let sealed = seal_totp(&state, &auth.username, &secret)?;
    state
        .store
        .replace_totp(auth.user_id, &sealed, step, &auth.token_hash, now)?;
    state.audit(&auth.username, "auth.authenticator_replace", "", "")?;
    state.tell_owner("The authenticator app was replaced.".into());
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/account/recovery-codes", tag = "account",
    responses((status = 200, body = RecoveryCodes),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn replace_recovery_codes(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<RecoveryCodes>> {
    auth.require(RiskLevel::High, state.now())?;
    let (recovery_codes, hashes) = new_recovery_codes()?;
    state.store.replace_recovery_codes(auth.user_id, &hashes)?;
    state.audit(&auth.username, "auth.recovery_codes_replace", "", "")?;
    state.tell_owner("New recovery codes were made.".into());
    Ok(Json(RecoveryCodes { recovery_codes }))
}

/// Ending sessions needs no fresh second factor: it only takes access
/// away, and it is what the owner does first when something looks wrong.
#[utoipa::path(delete, path = "/api/account/sessions/{id}", tag = "account",
    params(("id" = String, Path, description = "Session id")),
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub(crate) async fn end_session(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    state.store.end_session(auth.user_id, &id)?;
    state.audit(&auth.username, "auth.session_end", &id, "")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends every session but the one that asks.
#[utoipa::path(delete, path = "/api/account/sessions", tag = "account",
    responses((status = 200, body = SessionsEnded)))]
pub(crate) async fn end_other_sessions(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<SessionsEnded>> {
    let ended = state
        .store
        .end_other_sessions(auth.user_id, &auth.token_hash)?;
    state.audit(
        &auth.username,
        "auth.session_end_others",
        "",
        &ended.to_string(),
    )?;
    Ok(Json(SessionsEnded { ended }))
}
