//! Making, listing and ending API tokens (ADR-0034). All of it needs a
//! browser session: a token can neither make another one nor see the list.
//! What a token may do then is in [`crate::access`].

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::RiskLevel;
use kh_policy::token::TokenRight;
use kh_secrets::Token;
use kh_store::api_tokens::{ApiTokenRow, NewApiToken};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::{Caller, Who};
use crate::apps::slug;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// Expired tokens count too, until they are removed.
const MAX_TOKENS: usize = 50;
const MAX_NAME: usize = 40;
const DAY_SECS: i64 = 24 * 60 * 60;
/// Every token ends by itself: one that was forgotten in some script
/// should not open the server for ever.
const DAYS: std::ops::RangeInclusive<u32> = 1..=365;

/// What a token may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApiRight {
    /// See apps, deployments, jobs, metrics and alerts.
    Read,
    /// Read what apps, builds and tasks print.
    Logs,
    /// Deploy an app from its saved source, and roll back.
    Deploy,
    /// Stop, start and restart apps; run a schedule or a backup now.
    Operate,
    /// Create apps and change their settings. Enough to run any program as
    /// the app, with its data.
    Configure,
    /// Read and change files in volumes; make and download database dumps.
    Data,
}

impl From<ApiRight> for TokenRight {
    fn from(r: ApiRight) -> Self {
        match r {
            ApiRight::Read => TokenRight::Read,
            ApiRight::Logs => TokenRight::Logs,
            ApiRight::Deploy => TokenRight::Deploy,
            ApiRight::Operate => TokenRight::Operate,
            ApiRight::Configure => TokenRight::Configure,
            ApiRight::Data => TokenRight::Data,
        }
    }
}

impl From<TokenRight> for ApiRight {
    fn from(r: TokenRight) -> Self {
        match r {
            TokenRight::Read => ApiRight::Read,
            TokenRight::Logs => ApiRight::Logs,
            TokenRight::Deploy => ApiRight::Deploy,
            TokenRight::Operate => ApiRight::Operate,
            TokenRight::Configure => ApiRight::Configure,
            TokenRight::Data => ApiRight::Data,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateToken {
    /// What it is for, such as `github-actions`: 1 to 40 letters, digits,
    /// spaces, dots, dashes and underscores. The audit log shows it.
    pub(crate) name: String,
    /// At least one.
    pub(crate) rights: Vec<ApiRight>,
    /// Names of the apps it is for; null for every app, also later ones.
    pub(crate) apps: Option<Vec<String>>,
    /// Days until it stops working (1 to 365).
    pub(crate) expires_in_days: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ApiTokenView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) rights: Vec<ApiRight>,
    /// Null for every app. Empty when each app it was for has been deleted.
    pub(crate) apps: Option<Vec<String>>,
    pub(crate) created_at: i64,
    pub(crate) expires_at: i64,
    pub(crate) expired: bool,
    /// To the minute.
    pub(crate) last_used_at: Option<i64>,
}

impl ApiTokenView {
    fn new(row: ApiTokenRow, now: i64) -> Self {
        let rights = row.rights.iter().filter_map(|r| TokenRight::parse(r));
        Self {
            rights: rights.map(ApiRight::from).collect(),
            id: row.public_id,
            name: row.name,
            apps: row.apps,
            created_at: row.created_at,
            expires_at: row.expires_at,
            expired: row.expires_at <= now,
            last_used_at: row.last_used_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct TokenCreated {
    /// The token itself. Shown once: only its hash is stored.
    pub(crate) token: String,
    pub(crate) info: ApiTokenView,
}

impl std::fmt::Debug for TokenCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TokenCreated({})", self.info.id)
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TokensRevoked {
    pub(crate) revoked: usize,
}

/// A name that is safe to show in the panel, the audit log and a chat.
fn valid_name(raw: &str) -> ApiResult<&str> {
    let name = raw.trim();
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_');
    if name.is_empty() || name.len() > MAX_NAME || !name.chars().all(ok) {
        return Err(ApiError::bad(format!(
            "the name must have 1 to {MAX_NAME} letters, digits, spaces, dots, dashes or underscores"
        )));
    }
    Ok(name)
}

/// The apps in a request, each of which must exist.
fn valid_apps(state: &AppState, asked: &[String]) -> ApiResult<Vec<String>> {
    if asked.is_empty() {
        return Err(ApiError::bad("name at least one app, or choose every app"));
    }
    let mut apps = BTreeSet::new();
    for raw in asked {
        let app = slug(raw)?;
        if state.store.app(app.as_str())?.is_none() {
            return Err(ApiError::bad(format!("there is no app named {app}")));
        }
        apps.insert(app.as_str().to_owned());
    }
    Ok(apps.into_iter().collect())
}

/// For the audit log and the owner's webhook.
fn describe(rights: &[&str], apps: Option<&[String]>, days: u32) -> String {
    let apps = apps.map_or_else(|| "every app".to_owned(), |a| a.join(", "));
    format!("{} on {apps}, for {days} day(s)", rights.join(", "))
}

#[utoipa::path(get, path = "/api/tokens", tag = "tokens",
    responses((status = 200, body = Vec<ApiTokenView>, description = "Newest first, expired ones too"),
        (status = 401, body = ErrorBody)))]
pub(crate) async fn list_tokens(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<Vec<ApiTokenView>>> {
    let now = state.now();
    let rows = state.store.api_tokens(auth.user_id)?;
    Ok(Json(
        rows.into_iter()
            .map(|r| ApiTokenView::new(r, now))
            .collect(),
    ))
}

#[utoipa::path(post, path = "/api/tokens", tag = "tokens", request_body = CreateToken,
    responses((status = 201, body = TokenCreated, description = "The token is shown only in this answer"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody, description = "The name is taken, or there are 50 tokens")))]
pub(crate) async fn create_token(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<CreateToken>,
) -> ApiResult<(StatusCode, Json<TokenCreated>)> {
    let now = state.now();
    auth.require(RiskLevel::High, now)?;
    let name = valid_name(&req.name)?;
    if req.rights.is_empty() {
        return Err(ApiError::bad("choose at least one right"));
    }
    if !DAYS.contains(&req.expires_in_days) {
        return Err(ApiError::bad(format!(
            "a token lasts {} to {} days",
            DAYS.start(),
            DAYS.end()
        )));
    }
    let apps = req
        .apps
        .as_deref()
        .map(|a| valid_apps(&state, a))
        .transpose()?;
    if state.store.api_tokens(auth.user_id)?.len() >= MAX_TOKENS {
        return Err(ApiError::Conflict(format!(
            "there are {MAX_TOKENS} tokens already; revoke one you no longer use"
        )));
    }
    let rights: BTreeSet<TokenRight> = req.rights.iter().map(|r| (*r).into()).collect();
    let rights: Vec<&str> = rights.into_iter().map(TokenRight::as_str).collect();
    let token = Token::api()?;
    let id = state.store.create_api_token(
        &NewApiToken {
            token_hash: &token.hash(),
            user_id: auth.user_id,
            name,
            rights: &rights,
            apps: apps.as_deref(),
            expires_at: now + i64::from(req.expires_in_days) * DAY_SECS,
        },
        now,
    )?;
    let what = describe(&rights, apps.as_deref(), req.expires_in_days);
    let target = format!("{name} ({id})");
    state.audit(&auth.username, "auth.token_create", &target, &what)?;
    state.tell_owner(format!("The API token {name} was made: {what}."));
    let row = state
        .store
        .api_token(&token.hash())?
        .ok_or(ApiError::NotFound)?;
    Ok((
        StatusCode::CREATED,
        Json(TokenCreated {
            token: token.expose().to_owned(),
            info: ApiTokenView::new(row, now),
        }),
    ))
}

/// Like ending a session, this needs no fresh second factor: it only takes
/// access away. Work the token already started is finished.
#[utoipa::path(delete, path = "/api/tokens/{id}", tag = "tokens",
    params(("id" = String, Path, description = "Token id")),
    responses((status = 204, description = "It stops working at once"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn revoke_token(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let name = state.store.delete_api_token(auth.user_id, &id)?;
    let target = format!("{name} ({id})");
    state.audit(&auth.username, "auth.token_revoke", &target, "")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends every token at once, for when one may have leaked.
#[utoipa::path(delete, path = "/api/tokens", tag = "tokens",
    responses((status = 200, body = TokensRevoked)))]
pub(crate) async fn revoke_tokens(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<TokensRevoked>> {
    let revoked = state.store.delete_api_tokens()?;
    let count = revoked.to_string();
    state.audit(&auth.username, "auth.token_revoke_all", "", &count)?;
    Ok(Json(TokensRevoked { revoked }))
}

/// What the token that asks may do, so a script can check before it starts.
#[utoipa::path(get, path = "/api/token", tag = "tokens",
    responses((status = 200, body = ApiTokenView),
        (status = 400, body = ErrorBody, description = "Asked from a browser session"),
        (status = 401, body = ErrorBody)))]
pub(crate) async fn get_own_token(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<Json<ApiTokenView>> {
    match auth.who() {
        Who::Token(t) => Ok(Json(ApiTokenView::new(t.row.clone(), state.now()))),
        Who::Session(_) => Err(ApiError::bad(
            "this endpoint describes the API token that asks; send one",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_plain() {
        for good in ["ci", "GitHub Actions", "backup_2.home-nas", " trimmed "] {
            assert!(valid_name(good).is_ok(), "{good}");
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in [
            "",
            "  ",
            "a\nb",
            "<b>",
            "caf\u{e9}",
            "a\u{202e}b",
            "a:b",
            &long,
        ] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_right_has_the_same_name_on_both_sides() {
        for right in TokenRight::ALL {
            let shown = serde_json::to_value(ApiRight::from(right)).unwrap();
            assert_eq!(shown, right.as_str());
            assert_eq!(TokenRight::from(ApiRight::from(right)), right);
        }
    }
}
