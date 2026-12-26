//! Job status for the UI.

use axum::Json;
use axum::extract::{Path, State};
use kh_core::JobKind;
use kh_store::jobs::JobRow;
use serde::Serialize;
use utoipa::ToSchema;

use crate::access::Caller;
use crate::error::ErrorBody;
use crate::{ApiError, ApiResult, AppState};

/// How many jobs the list holds.
const LISTED: u32 = 50;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct JobView {
    pub(crate) id: i64,
    /// deploy, remove_app, apply_route, ...
    pub(crate) kind: String,
    pub(crate) app: Option<String>,
    /// queued, running, succeeded or failed.
    pub(crate) state: String,
    pub(crate) attempts: i64,
    pub(crate) last_error: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

impl From<JobRow> for JobView {
    fn from(j: JobRow) -> Self {
        let kind = serde_json::from_str::<serde_json::Value>(&j.kind_json)
            .ok()
            .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
            .unwrap_or_default();
        Self {
            id: j.id,
            kind,
            app: j.app_slug,
            state: j.state,
            attempts: j.attempts,
            last_error: j.last_error,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}

/// The job of this kind that waits for its first try, if there is one.
pub(crate) fn waiting(state: &AppState, kind: &JobKind) -> ApiResult<Option<JobView>> {
    let json = serde_json::to_string(kind).map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(state.store.waiting_job(&json)?.map(Into::into))
}

/// Queues a job, records it and wakes the worker.
/// `actor` goes to the audit log.
pub(crate) fn enqueue(state: &AppState, actor: &str, kind: &JobKind) -> ApiResult<JobView> {
    let json = serde_json::to_string(kind).map_err(|e| ApiError::Internal(e.to_string()))?;
    let app = kind.app().map(kh_core::AppSlug::as_str);
    let id = state.store.enqueue_job(&json, app, state.now())?;
    state.audit(actor, "job.enqueue", app.unwrap_or_default(), &json)?;
    state.jobs.notify_one();
    let row = state.store.job(id)?.ok_or(ApiError::NotFound)?;
    Ok(row.into())
}

#[utoipa::path(get, path = "/api/jobs/{id}", tag = "jobs",
    params(("id" = i64, Path, description = "Job id")),
    responses((status = 200, body = JobView), (status = 404, body = ErrorBody)))]
pub(crate) async fn get_job(
    State(state): State<AppState>,
    auth: Caller,
    Path(id): Path<i64>,
) -> ApiResult<Json<JobView>> {
    let job = state
        .store
        .job(id)?
        .filter(|j| auth.sees(j.app_slug.as_deref()))
        .ok_or(ApiError::NotFound)?;
    Ok(Json(job.into()))
}

#[utoipa::path(get, path = "/api/jobs", tag = "jobs",
    responses((status = 200, body = Vec<JobView>)))]
pub(crate) async fn list_jobs(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<Json<Vec<JobView>>> {
    let jobs = match auth.only_apps() {
        None => state.store.recent_jobs(None, LISTED)?,
        Some(apps) => {
            let mut jobs = Vec::new();
            for app in apps {
                jobs.extend(state.store.recent_jobs(Some(app), LISTED)?);
            }
            jobs.sort_by_key(|j| std::cmp::Reverse(j.id));
            jobs.truncate(LISTED as usize);
            jobs
        }
    };
    Ok(Json(jobs.into_iter().map(Into::into).collect()))
}
