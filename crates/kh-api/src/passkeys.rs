//! Passkeys as a second factor: asking the browser for one, checking the
//! answer, adding and removing them (ADR-0021).

use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::header::{HOST, ORIGIN};
use axum::http::request::Parts;
use data_encoding::BASE64URL_NOPAD;
use kh_core::RiskLevel;
use kh_secrets::passkey::{
    self, Algorithm, Assertion, Credential, PasskeyError, Registration, RelyingParty,
};
use kh_store::auth::UserRow;
use kh_store::passkeys::{NewPasskey, PasskeyRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::challenges::{CHALLENGE_SECS, Purpose};
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

const MAX_PASSKEYS: usize = 20;

/// The address of the panel as the browser sees it. Refuses requests from
/// where no browser offers passkeys.
pub(crate) struct Site(RelyingParty);

impl FromRequestParts<AppState> for Site {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> ApiResult<Self> {
        let origin = parts.headers.get(ORIGIN).and_then(|v| v.to_str().ok());
        // The origin guard has already compared Origin with Host.
        origin
            .and_then(RelyingParty::from_origin)
            .map(Site)
            .ok_or_else(|| {
                ApiError::bad(
                    "passkeys need the panel open at http://localhost or an https:// host name",
                )
            })
    }
}

/// The host name the panel is open at, if passkeys can be tied to it.
pub(crate) struct HostName(pub(crate) Option<String>);

impl FromRequestParts<AppState> for HostName {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Self::Rejection> {
        let host = parts.headers.get(HOST).and_then(|v| v.to_str().ok());
        Ok(Self(host.and_then(|h| {
            passkey::host_name(&h.to_ascii_lowercase()).map(str::to_owned)
        })))
    }
}

/// Points at a passkey the browser may use. Binary values are base64url
/// without padding throughout.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PasskeyRef {
    pub(crate) id: String,
    /// Hints on how to reach the device, such as `usb` or `internal`.
    pub(crate) transports: Vec<String>,
}

/// Options for `navigator.credentials.get()`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PasskeyRequest {
    pub(crate) challenge: String,
    pub(crate) rp_id: String,
    pub(crate) timeout_ms: i64,
    /// Empty when signing in: the panel does not say which passkeys exist,
    /// and the browser offers those it has for this host name.
    pub(crate) credentials: Vec<PasskeyRef>,
}

/// What `navigator.credentials.get()` answered.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasskeyAnswer {
    pub(crate) id: String,
    pub(crate) client_data_json: String,
    pub(crate) authenticator_data: String,
    pub(crate) signature: String,
    pub(crate) user_handle: Option<String>,
}

/// Options for `navigator.credentials.create()`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PasskeyCreation {
    pub(crate) challenge: String,
    pub(crate) rp_id: String,
    pub(crate) timeout_ms: i64,
    /// Random, so it says nothing about the account.
    pub(crate) user_id: String,
    pub(crate) username: String,
    /// COSE algorithm numbers in order of preference.
    pub(crate) algorithms: Vec<i64>,
    /// Devices that already hold a passkey for this account.
    pub(crate) exclude: Vec<PasskeyRef>,
}

/// What `navigator.credentials.create()` answered.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasskeyCreated {
    /// Shown in the list of passkeys.
    pub(crate) name: String,
    pub(crate) client_data_json: String,
    /// From `getAuthenticatorData()`.
    pub(crate) authenticator_data: String,
    /// From `getPublicKey()`: DER SubjectPublicKeyInfo.
    pub(crate) public_key: String,
    /// From `getPublicKeyAlgorithm()`.
    pub(crate) algorithm: i64,
    /// From `getTransports()`.
    pub(crate) transports: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PasskeyView {
    pub(crate) id: i64,
    pub(crate) name: String,
    /// The host name it works at.
    pub(crate) host: String,
    /// True if that is where the panel is open now.
    pub(crate) works_here: bool,
    /// True if the device keeps a copy elsewhere, such as a cloud account.
    pub(crate) synced: bool,
    pub(crate) created_at: i64,
    pub(crate) last_used_at: Option<i64>,
}

impl PasskeyView {
    pub(crate) fn new(row: PasskeyRow, host: &HostName) -> Self {
        Self {
            id: row.id,
            works_here: host.0.as_ref() == Some(&row.key.rp_id),
            name: row.key.name,
            host: row.key.rp_id,
            synced: row.key.backed_up,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        }
    }
}

fn decode(value: &str) -> Result<Vec<u8>, PasskeyError> {
    BASE64URL_NOPAD
        .decode(value.as_bytes())
        .map_err(|_| PasskeyError::Malformed)
}

/// References to the account's passkeys for one host name.
fn refs(state: &AppState, user_id: i64, rp_id: &str) -> ApiResult<Vec<PasskeyRef>> {
    let rows = state.store.passkeys(user_id)?;
    Ok(rows
        .into_iter()
        .filter(|p| p.key.rp_id == rp_id)
        .map(|p| PasskeyRef {
            id: BASE64URL_NOPAD.encode(&p.key.credential_id),
            transports: p.key.transports,
        })
        .collect())
}

/// True if a passkey of this account works at `host`.
pub(crate) fn usable_at(state: &AppState, user_id: i64, host: &HostName) -> ApiResult<bool> {
    let Some(host) = &host.0 else {
        return Ok(false);
    };
    Ok(!refs(state, user_id, host)?.is_empty())
}

fn request(
    state: &AppState,
    purpose: Purpose,
    site: RelyingParty,
    credentials: Vec<PasskeyRef>,
) -> ApiResult<Json<PasskeyRequest>> {
    let rp_id = site.id().to_owned();
    let challenge = state.challenges.issue(purpose, site, state.now())?;
    Ok(Json(PasskeyRequest {
        challenge: BASE64URL_NOPAD.encode(&challenge),
        rp_id,
        timeout_ms: CHALLENGE_SECS * 1000,
        credentials,
    }))
}

/// Starts a sign-in with a passkey. The answer goes to `/api/auth/login`
/// with the username and password. Says nothing about which accounts or
/// passkeys exist.
#[utoipa::path(post, path = "/api/auth/login/passkey", tag = "auth",
    responses((status = 200, body = PasskeyRequest), (status = 400, body = ErrorBody)))]
pub(crate) async fn begin_login(
    State(state): State<AppState>,
    Site(site): Site,
) -> ApiResult<Json<PasskeyRequest>> {
    request(&state, Purpose::SignIn, site, Vec::new())
}

/// Starts a step-up with a passkey. The answer goes to `/api/auth/step-up`.
#[utoipa::path(post, path = "/api/auth/step-up/passkey", tag = "auth",
    responses((status = 200, body = PasskeyRequest), (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody)))]
pub(crate) async fn begin_step_up(
    State(state): State<AppState>,
    auth: Authed,
    Site(site): Site,
) -> ApiResult<Json<PasskeyRequest>> {
    let mine = refs(&state, auth.user_id, site.id())?;
    if mine.is_empty() {
        return Err(ApiError::bad("no passkey of yours works at this address"));
    }
    request(&state, Purpose::StepUp(auth.token_hash), site, mine)
}

/// An answer whose challenge has been spent.
pub(crate) struct Claimed {
    answer: PasskeyAnswer,
    /// What to check it against; `None` if the challenge was not good.
    issued: Option<(passkey::Challenge, RelyingParty)>,
}

pub(crate) fn claim(state: &AppState, answer: PasskeyAnswer, purpose: &Purpose) -> Claimed {
    let challenge = decode(&answer.client_data_json)
        .and_then(|json| passkey::claimed_challenge(&json))
        .ok();
    let issued = challenge.and_then(|c| {
        let site = state.challenges.take(&c, purpose, state.now())?;
        Some((c, site))
    });
    Claimed { answer, issued }
}

impl Claimed {
    /// True if the answer proves that `user` holds one of their passkeys.
    pub(crate) fn check(&self, state: &AppState, user: &UserRow) -> ApiResult<bool> {
        let id = decode(&self.answer.id).unwrap_or_default();
        let Some(row) = state.store.passkey(user.id, &id)? else {
            return Ok(false);
        };
        match self.verify(user, &row) {
            Ok(used) => Ok(state.store.mark_passkey_used(
                &row,
                used.sign_count,
                used.backed_up,
                state.now(),
            )?),
            Err(reason) => {
                let detail = format!("{}: {reason}", row.key.name);
                state.audit(&user.username, "auth.passkey_refused", "", &detail)?;
                Ok(false)
            }
        }
    }

    fn verify(&self, user: &UserRow, row: &PasskeyRow) -> Result<passkey::Used, PasskeyError> {
        let (challenge, site) = self.issued.as_ref().ok_or(PasskeyError::WrongChallenge)?;
        if site.id() != row.key.rp_id {
            return Err(PasskeyError::WrongOrigin);
        }
        if let Some(handle) = &self.answer.user_handle
            && decode(handle)? != user.webauthn_id
        {
            return Err(PasskeyError::Malformed);
        }
        let stored = Credential {
            id: row.key.credential_id.clone(),
            public_key: row.key.public_key.clone(),
            algorithm: Algorithm::from_cose(row.key.algorithm)
                .ok_or(PasskeyError::UnsupportedKey)?,
            sign_count: row.key.sign_count,
            backup_eligible: row.key.backup_eligible,
            backed_up: row.key.backed_up,
        };
        passkey::verify_assertion(
            site,
            challenge,
            &stored,
            &Assertion {
                client_data_json: &decode(&self.answer.client_data_json)?,
                authenticator_data: &decode(&self.answer.authenticator_data)?,
                signature: &decode(&self.answer.signature)?,
            },
        )
    }
}

/// Starts adding a passkey. The answer goes to `/api/account/passkeys`.
#[utoipa::path(post, path = "/api/account/passkeys/begin", tag = "account",
    responses((status = 200, body = PasskeyCreation), (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody, description = "The account has 20 passkeys")))]
pub(crate) async fn begin_adding(
    State(state): State<AppState>,
    auth: Authed,
    Site(site): Site,
) -> ApiResult<Json<PasskeyCreation>> {
    auth.require(RiskLevel::High, state.now())?;
    let user = state
        .store
        .user_by_id(auth.user_id)?
        .ok_or(ApiError::Unauthenticated)?;
    if state.store.passkeys(user.id)?.len() >= MAX_PASSKEYS {
        return Err(ApiError::Conflict(format!(
            "an account has at most {MAX_PASSKEYS} passkeys"
        )));
    }
    let rp_id = site.id().to_owned();
    let exclude = refs(&state, user.id, &rp_id)?;
    let purpose = Purpose::Register(auth.token_hash);
    let challenge = state.challenges.issue(purpose, site, state.now())?;
    Ok(Json(PasskeyCreation {
        challenge: BASE64URL_NOPAD.encode(&challenge),
        rp_id,
        timeout_ms: CHALLENGE_SECS * 1000,
        user_id: BASE64URL_NOPAD.encode(&user.webauthn_id),
        username: user.username,
        algorithms: Algorithm::ALL.map(Algorithm::cose).to_vec(),
        exclude,
    }))
}

fn valid_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    let ok = (1..=64).contains(&name.chars().count()) && !name.chars().any(char::is_control);
    ok.then(|| name.to_owned())
        .ok_or_else(|| ApiError::bad("a passkey's name must be 1-64 characters"))
}

fn check_created(
    state: &AppState,
    auth: &Authed,
    req: &PasskeyCreated,
) -> Result<(String, Credential), PasskeyError> {
    let client_data_json = decode(&req.client_data_json)?;
    let challenge = passkey::claimed_challenge(&client_data_json)?;
    let purpose = Purpose::Register(auth.token_hash.clone());
    let site = state
        .challenges
        .take(&challenge, &purpose, state.now())
        .ok_or(PasskeyError::WrongChallenge)?;
    let new = Registration {
        client_data_json: &client_data_json,
        authenticator_data: &decode(&req.authenticator_data)?,
        public_key: &decode(&req.public_key)?,
        algorithm: req.algorithm,
    };
    let credential = passkey::verify_registration(&site, &challenge, &new)?;
    Ok((site.id().to_owned(), credential))
}

#[utoipa::path(post, path = "/api/account/passkeys", tag = "account", request_body = PasskeyCreated,
    responses((status = 201, body = PasskeyView), (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody)))]
pub(crate) async fn add_passkey(
    State(state): State<AppState>,
    auth: Authed,
    host: HostName,
    Json(req): Json<PasskeyCreated>,
) -> ApiResult<(StatusCode, Json<PasskeyView>)> {
    // Step-up was checked when the challenge was issued to this session,
    // and choosing a device may take longer than it lasts.
    let name = valid_name(&req.name)?;
    let (rp_id, key) =
        check_created(&state, &auth, &req).map_err(|e| ApiError::bad(e.to_string()))?;
    let hint_ok = |t: &String| t.len() <= 32 && t.bytes().all(|b| b.is_ascii_graphic());
    let new = NewPasskey {
        name,
        rp_id,
        credential_id: key.id,
        public_key: key.public_key,
        algorithm: key.algorithm.cose(),
        sign_count: key.sign_count,
        backup_eligible: key.backup_eligible,
        backed_up: key.backed_up,
        transports: req.transports.into_iter().filter(hint_ok).take(8).collect(),
    };
    let now = state.now();
    let id = state.store.add_passkey(auth.user_id, &new, now)?;
    state.audit(&auth.username, "auth.passkey_add", &new.rp_id, &new.name)?;
    state.tell_owner(format!("The passkey \"{}\" was added.", new.name));
    let row = PasskeyRow {
        id,
        user_id: auth.user_id,
        key: new,
        created_at: now,
        last_used_at: None,
    };
    Ok((StatusCode::CREATED, Json(PasskeyView::new(row, &host))))
}

#[utoipa::path(delete, path = "/api/account/passkeys/{id}", tag = "account",
    params(("id" = i64, Path, description = "Passkey id")),
    responses((status = 204), (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn delete_passkey(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    let name = state.store.delete_passkey(auth.user_id, id)?;
    state.audit(&auth.username, "auth.passkey_delete", "", &name)?;
    state.tell_owner(format!("The passkey \"{name}\" was removed."));
    Ok(StatusCode::NO_CONTENT)
}
