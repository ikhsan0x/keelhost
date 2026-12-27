//! Editing an app after it was created, and rollback (ADR-0015).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::{DeploymentId, JobKind, RiskLevel, Source};
use kh_store::app_edit::AppSettings;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{
    AppView, Limits, SourceBody, container_port, load, slug, template_of, validate_domains, view,
};
use crate::error::ErrorBody;
use crate::git_access::drop_unused;
use crate::jobs::{JobView, enqueue};
use crate::{ApiError, ApiResult, AppState};

/// Replaces an app's settings as a whole.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateApp {
    pub(crate) source: SourceBody,
    /// Port the app listens on inside its container. Ignored for static
    /// sites, which use 8080, and for `git_auto`, which has a port of its own.
    #[serde(default)]
    pub(crate) internal_port: Option<u16>,
    pub(crate) limits: Limits,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainsBody {
    /// The complete list, 1 to 16 hostnames. A domain left out stops being
    /// served by this app.
    pub(crate) domains: Vec<String>,
}

#[utoipa::path(put, path = "/api/apps/{slug}", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = UpdateApp,
    responses((status = 200, body = AppView, description = "Saved; applies on the next deploy"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "An app does not change to or from a template")))]
pub(crate) async fn update_app(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<UpdateApp>,
) -> ApiResult<Json<AppView>> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let described = body.source.describe();
    let source = body.source.into_source()?;
    // The volume and database of a template fit no other app.
    if source.template() != template_of(&row)? {
        return Err(ApiError::Conflict(
            "an app cannot be changed to or from a template; create a new one".into(),
        ));
    }
    let mut internal_port = container_port(&source, body.internal_port)?;
    // What the last deploy found out stays true until the next one.
    if let Source::GitAuto { hints, .. } = &source
        && hints.port.is_none()
        && row.source_json.contains("\"git_auto\"")
    {
        internal_port = row.internal_port;
    }
    let limits = body.limits.validate()?;
    let source_json =
        serde_json::to_string(&source).map_err(|e| ApiError::Internal(e.to_string()))?;
    let new = AppSettings {
        source_json: &source_json,
        internal_port,
        limits,
    };
    if !state.store.update_app(&row.slug, &new, state.now())? {
        return Err(ApiError::NotFound);
    }
    state.audit(
        auth.actor(),
        "app.update",
        &row.slug,
        &format!(
            "{described}, port {internal_port}, {} MiB, {} millicores, {} processes",
            limits.memory_mib, limits.cpu_millis, limits.pids
        ),
    )?;
    drop_unused(&state, auth.actor(), &row.slug, &source)?;
    Ok(Json(view(&state, load(&state, &raw)?)?))
}

#[utoipa::path(put, path = "/api/apps/{slug}/domains", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = DomainsBody,
    responses((status = 202, body = JobView, description = "Saved; the job updates DNS and the route"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Another app has one of the domains")))]
pub(crate) async fn put_domains(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<DomainsBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let app = slug(&row.slug)?;
    let domains = validate_domains(&state, &body.domains)?;
    if !state
        .store
        .set_app_domains(&row.slug, &domains, state.now())?
    {
        return Err(ApiError::NotFound);
    }
    state.audit(
        auth.actor(),
        "app.domains.set",
        &row.slug,
        &domains.join(", "),
    )?;
    // Always queued: a deploy that is running now may have read the old
    // list, and this job runs after it.
    let job = enqueue(&state, auth.actor(), &JobKind::ApplyRoute { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(post, path = "/api/apps/{slug}/deployments/{id}/rollback", tag = "apps",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Deployment to run again")),
    responses((status = 202, body = JobView, description = "Rollback queued"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "This deployment was never live, or is live now")))]
pub(crate) async fn roll_back(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let deployment = state
        .store
        .deployment(id)?
        .filter(|d| d.app_slug == row.slug)
        .ok_or(ApiError::NotFound)?;
    if !deployment.can_roll_back() {
        return Err(ApiError::Conflict(format!(
            "deployment {id} cannot be rolled back to: only a version that was live and has been replaced can"
        )));
    }
    let to = DeploymentId(u64::try_from(id).map_err(|_| ApiError::NotFound)?);
    let app = slug(&row.slug)?;
    let job = enqueue(&state, auth.actor(), &JobKind::Rollback { app, to })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
