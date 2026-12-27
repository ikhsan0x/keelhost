//! Runtime logs, and stopping and starting an app (ADR-0016).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use kh_core::{AppSlug, JobKind, RiskLevel};
use kh_deploy::HelperError;
use kh_protocol::{ErrorCode, LogStream, ReadLogs};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::access::Caller;
use crate::apps::{load, slug};
use crate::error::ErrorBody;
use crate::jobs::{JobView, enqueue};
use crate::{ApiError, ApiResult, AppState};

const DEFAULT_LINES: u16 = 200;

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct LogQuery {
    /// How many of the newest lines, 1 to 500. Default 200.
    pub(crate) lines: Option<u16>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LogLineView {
    /// RFC 3339 time; empty if the server has none for this line.
    pub(crate) at: String,
    /// True for standard error.
    pub(crate) stderr: bool,
    /// Values of the app's environment appear as `[NAME]`.
    pub(crate) text: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RuntimeLogs {
    pub(crate) deployment: i64,
    /// Oldest first.
    pub(crate) lines: Vec<LogLineView>,
    /// True when some of the requested lines did not fit one answer.
    pub(crate) truncated: bool,
}

fn no_live() -> ApiError {
    ApiError::Conflict("the app has no live deployment".into())
}

#[utoipa::path(get, path = "/api/apps/{slug}/logs", tag = "apps",
    params(("slug" = String, Path, description = "App slug"), LogQuery),
    responses((status = 200, body = RuntimeLogs),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Nothing is deployed"),
        (status = 502, body = ErrorBody, description = "The helper or Docker did not answer")))]
pub(crate) async fn runtime_logs(
    State(state): State<AppState>,
    _auth: Caller,
    Path(raw): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<RuntimeLogs>> {
    let row = load(&state, &raw)?;
    let lines = q.lines.unwrap_or(DEFAULT_LINES);
    if !ReadLogs::LINES.contains(&lines) {
        return Err(ApiError::bad("lines must be 1 to 500"));
    }
    let live = state
        .store
        .live_deployment(&row.slug)?
        .ok_or_else(no_live)?;
    let app = kh_deploy::app_name(&slug(&row.slug)?).map_err(|e| ApiError::bad(e.to_string()))?;
    let number = u64::try_from(live.id).map_err(|e| ApiError::Internal(e.to_string()))?;
    let reader = state
        .logs
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("runtime logs are not available".into()))?;
    let (lines, truncated) = reader.tail(app, number, lines).await.map_err(|e| match e {
        HelperError::Refused {
            code: ErrorCode::Conflict,
            message,
            ..
        } => ApiError::Conflict(message),
        e => ApiError::Upstream(e.to_string()),
    })?;
    Ok(Json(RuntimeLogs {
        deployment: live.id,
        lines: lines
            .into_iter()
            .map(|l| LogLineView {
                at: l.at,
                stderr: l.stream == LogStream::Stderr,
                text: l.text,
            })
            .collect(),
        truncated,
    }))
}

/// Queues a job that acts on the live container.
fn control(
    state: &AppState,
    auth: &Caller,
    raw: &str,
    kind: impl FnOnce(AppSlug) -> JobKind,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(state, raw)?;
    state
        .store
        .live_deployment(&row.slug)?
        .ok_or_else(no_live)?;
    let job = enqueue(state, auth.actor(), &kind(slug(&row.slug)?))?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(post, path = "/api/apps/{slug}/stop", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued; the app stays down until it is started or deployed"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Nothing is deployed")))]
pub(crate) async fn stop_app(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    control(&state, &auth, &raw, |app| JobKind::Stop { app })
}

#[utoipa::path(post, path = "/api/apps/{slug}/start", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Nothing is deployed")))]
pub(crate) async fn start_app(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    control(&state, &auth, &raw, |app| JobKind::Start { app })
}

#[utoipa::path(post, path = "/api/apps/{slug}/restart", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued; the same container, so changed settings need a deploy"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Nothing is deployed")))]
pub(crate) async fn restart_app(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    control(&state, &auth, &raw, |app| JobKind::Restart { app })
}
