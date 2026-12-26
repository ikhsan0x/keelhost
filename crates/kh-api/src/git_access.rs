//! The access token of a private repository (ADR-0020).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::source::GitUrl;
use kh_core::{RiskLevel, Source};
use kh_deploy::source::FetchError;
use kh_deploy::source::access::{self, AccessError, RepoAccess};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::apps::load;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitAccessBody {
    /// Only for hosts that check it, such as GitLab with a deploy token.
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// An access token that may read the repository. It is tried before it
    /// is saved, and never returned.
    pub(crate) token: String,
}

impl std::fmt::Debug for GitAccessBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitAccessBody(..)")
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct GitAccessView {
    /// The only host the token is sent to.
    pub(crate) host: String,
    pub(crate) saved_at: i64,
}

fn shown_host(url: &GitUrl) -> String {
    match url.port() {
        443 => url.host().to_owned(),
        port => format!("{}:{port}", url.host()),
    }
}

/// The app's saved token, if it is for the host the app uses now.
pub(crate) fn git_access_view(
    state: &AppState,
    slug: &str,
    source: &Source,
) -> ApiResult<Option<GitAccessView>> {
    let Some((url, _)) = source.repository() else {
        return Ok(None);
    };
    let saved = access::saved_at(&state.store, slug, &url)?;
    Ok(saved.map(|saved_at| GitAccessView {
        host: shown_host(&url),
        saved_at,
    }))
}

/// Checks the token against the repository of `source`.
pub(crate) async fn try_token(
    state: &AppState,
    source: &Source,
    body: &GitAccessBody,
) -> ApiResult<(GitUrl, RepoAccess)> {
    let (url, branch) = source.repository().ok_or_else(|| {
        ApiError::Conflict("only an app from a Git repository can have an access token".into())
    })?;
    let access = RepoAccess::parse(&url, body.username.as_deref(), &body.token)
        .map_err(|e| ApiError::bad(e.to_string()))?;
    let repos = state
        .repos
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("Git is not available".into()))?;
    match repos.check(&url, branch, &access).await {
        // The host let us in; a wrong branch name is for the source form.
        Ok(()) | Err(FetchError::Source(_)) => Ok((url, access)),
        Err(e) if e.is_transient() => Err(ApiError::Upstream(e.to_string())),
        Err(e) => Err(ApiError::bad(e.to_string())),
    }
}

pub(crate) fn save_token(
    state: &AppState,
    auth: &Authed,
    slug: &str,
    url: &GitUrl,
    access: &RepoAccess,
) -> ApiResult<()> {
    access::save(&state.store, &state.key, slug, url, access, state.now()).map_err(
        |e| match e {
            AccessError::Store(e) => e.into(),
            e => ApiError::Internal(e.to_string()),
        },
    )?;
    state.audit(&auth.username, "app.git_access.set", slug, &shown_host(url))
}

/// Drops tokens the app has no more use for: it was pointed at another
/// host, or no longer comes from Git.
pub(crate) fn drop_unused(
    state: &AppState,
    auth: &Authed,
    slug: &str,
    source: &Source,
) -> ApiResult<()> {
    let url = source.repository().map(|(url, _)| url);
    if access::keep_only(&state.store, slug, url.as_ref())? {
        let why = "the app no longer uses that host";
        state.audit(&auth.username, "app.git_access.delete", slug, why)?;
    }
    Ok(())
}

fn stored_source(slug: &str, json: &str) -> ApiResult<Source> {
    serde_json::from_str(json)
        .map_err(|e| ApiError::Internal(format!("stored source of {slug}: {e}")))
}

#[utoipa::path(put, path = "/api/apps/{slug}/git-access", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = GitAccessBody,
    responses((status = 204, description = "The host accepted the token; stored encrypted"),
        (status = 400, body = ErrorBody, description = "The host refused the token"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app does not come from Git, or its source changed meanwhile"),
        (status = 502, body = ErrorBody, description = "The Git host did not answer")))]
pub(crate) async fn put_git_access(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(body): Json<GitAccessBody>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let source = stored_source(&row.slug, &row.source_json)?;
    let (url, access) = try_token(&state, &source, &body).await?;
    // The host may take a while to answer; the app can be gone by then.
    if load(&state, &raw)?.source_json != row.source_json {
        return Err(ApiError::Conflict(
            "the app's source changed while the token was checked; try again".into(),
        ));
    }
    save_token(&state, &auth, &row.slug, &url, &access)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/apps/{slug}/git-access", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 204),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody, description = "No such app, or no token saved")))]
pub(crate) async fn delete_git_access(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    if !access::keep_only(&state.store, &row.slug, None)? {
        return Err(ApiError::NotFound);
    }
    state.audit(&auth.username, "app.git_access.delete", &row.slug, "")?;
    Ok(StatusCode::NO_CONTENT)
}
