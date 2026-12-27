//! Room on the server's disk: larger volumes, volumes nothing needs any
//! more (ADR-0030), and old images (ADR-0031). All changes are jobs.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::{JobKind, RiskLevel};
use kh_deploy::images::{ImageError, KEEP_VERSIONS, KEEP_VERSIONS_RANGE, keep_versions};
use kh_protocol::EnsureVolume;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{AppView, latest_volumes, load, slug, template_of, view};
use crate::error::ErrorBody;
use crate::jobs::{JobView, enqueue};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrowBody {
    /// The new size, more than the volume has now (at most 1048576).
    pub(crate) size_mib: u32,
}

/// Which of an app's volumes a request is about.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VolumeOf {
    /// The app's own files.
    App,
    /// Those of its database.
    Database,
}

/// Images on the server, whoever they belong to.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImagesView {
    pub(crate) count: u32,
    pub(crate) total_bytes: u64,
    /// How many of them no app needs.
    pub(crate) removable: u32,
    /// Space that removing those frees, at least.
    pub(crate) removable_bytes: u64,
    /// How many earlier versions of each app stay ready for a rollback.
    pub(crate) keep_versions: u32,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageSettings {
    /// Earlier versions to keep for each app (1 to 50).
    pub(crate) keep_versions: u32,
}

impl From<ImageError> for ApiError {
    fn from(e: ImageError) -> Self {
        match e {
            ImageError::Store(e) => e.into(),
            ImageError::TooMany(_) => ApiError::Conflict(e.to_string()),
            ImageError::Helper(_) => ApiError::Upstream(e.to_string()),
        }
    }
}

fn check_growth(have: u32, want: u32) -> ApiResult<()> {
    let max = *EnsureVolume::SIZE_MIB.end();
    if want <= have || want > max {
        return Err(ApiError::bad(format!(
            "the volume has {have} MiB and can only get larger, up to {max} MiB"
        )));
    }
    Ok(())
}

#[utoipa::path(post, path = "/api/apps/{slug}/volume/grow", tag = "apps",
    params(("slug" = String, Path, description = "App slug")), request_body = GrowBody,
    responses((status = 202, body = JobView, description = "Queued. The app keeps running"),
        (status = 400, body = ErrorBody, description = "Not more than it has now"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no volume")))]
pub(crate) async fn grow_volume(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<GrowBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    let Some(volume) = &app.volume else {
        return Err(ApiError::Conflict("the app has no volume".into()));
    };
    check_growth(volume.size_mib, body.size_mib)?;
    let kind = JobKind::GrowVolume {
        app: slug(&app.slug)?,
        database: false,
        size_mib: body.size_mib,
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(enqueue(&state, auth.actor(), &kind)?),
    ))
}

#[utoipa::path(post, path = "/api/apps/{slug}/database/grow", tag = "databases",
    params(("slug" = String, Path, description = "App slug")), request_body = GrowBody,
    responses((status = 202, body = JobView, description = "Queued. The database keeps running"),
        (status = 400, body = ErrorBody, description = "Not more than it has now"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no database")))]
pub(crate) async fn grow_database(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<GrowBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    let Some(database) = state.store.database(&app.slug)? else {
        return Err(ApiError::Conflict("the app has no database".into()));
    };
    check_growth(database.size_mib, body.size_mib)?;
    let kind = JobKind::GrowVolume {
        app: slug(&app.slug)?,
        database: true,
        size_mib: body.size_mib,
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(enqueue(&state, auth.actor(), &kind)?),
    ))
}

#[utoipa::path(delete, path = "/api/apps/{slug}/volume", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 200, body = AppView,
            description = "Saved; from the next deploy on the app runs without it. The data is kept"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no volume, or comes from a template that needs it")))]
pub(crate) async fn detach_volume(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<Json<AppView>> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    if let Some(template) = template_of(&app)? {
        return Err(ApiError::Conflict(format!(
            "{} keeps its files in this volume",
            template.title()
        )));
    }
    if !state.store.detach_volume(&app.slug, state.now())? {
        return Err(ApiError::Conflict("the app has no volume".into()));
    }
    state.audit(auth.actor(), "app.volume.detach", &app.slug, "")?;
    Ok(Json(view(&state, load(&state, &raw)?)?))
}

#[utoipa::path(delete, path = "/api/volumes/{app}/{of}", tag = "apps",
    params(("app" = String, Path, description = "Name of the app, which may be deleted"),
        ("of" = inline(VolumeOf), Path, description = "`app` or `database`")),
    responses((status = 202, body = JobView, description = "Queued. Everything in the volume is deleted for good"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody, description = "There is no such volume"),
        (status = 409, body = ErrorBody, description = "An app or a database uses it, or a backup is running")))]
pub(crate) async fn delete_volume(
    State(state): State<AppState>,
    auth: Authed,
    Path((raw, of)): Path<(String, VolumeOf)>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let app = slug(&raw)?;
    let database = matches!(of, VolumeOf::Database);
    let name = app.as_str();
    if database && state.store.database(name)?.is_some() {
        return Err(ApiError::Conflict(format!(
            "it belongs to the database of {name}; remove the database first"
        )));
    }
    let row = state.store.app(name)?;
    if !database && row.is_some_and(|r| r.volume.is_some()) {
        return Err(ApiError::Conflict(format!(
            "{name} uses this volume; remove it from the app and deploy first"
        )));
    }
    let known = latest_volumes(&state)?;
    if !known
        .iter()
        .any(|v| v.app == name && v.database == database)
    {
        return Err(ApiError::NotFound);
    }
    if let Some(activity) = state.backups.as_ref().and_then(|b| b.activity()) {
        return Err(kh_deploy::backup::BackupError::Busy(activity).into());
    }
    let job = enqueue(
        &state,
        &auth.username,
        &JobKind::DestroyVolume { app, database },
    )?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(get, path = "/api/images", tag = "system",
    responses((status = 200, body = ImagesView), (status = 401, body = ErrorBody),
        (status = 502, body = ErrorBody, description = "The helper or Docker did not answer")))]
pub(crate) async fn list_images(
    State(state): State<AppState>,
    _auth: Caller,
) -> ApiResult<Json<ImagesView>> {
    let images = state
        .images
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("images are not available".into()))?;
    let usage = images.count().await?;
    Ok(Json(ImagesView {
        count: usage.images,
        total_bytes: usage.total_bytes,
        removable: usage.removed,
        removable_bytes: usage.freed_bytes,
        keep_versions: keep_versions(&state.store)?,
    }))
}

#[utoipa::path(put, path = "/api/images/settings", tag = "system", request_body = ImageSettings,
    responses((status = 204, description = "Saved; applies from the next cleanup on"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn put_image_settings(
    State(state): State<AppState>,
    auth: Authed,
    Json(body): Json<ImageSettings>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let range = KEEP_VERSIONS_RANGE;
    if !range.contains(&body.keep_versions) {
        return Err(ApiError::bad(format!(
            "keep {} to {} versions",
            range.start(),
            range.end()
        )));
    }
    let versions = body.keep_versions.to_string();
    state.store.set_setting(KEEP_VERSIONS, &versions)?;
    state.audit(&auth.username, "images.settings", "", &versions)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/images/clean", tag = "system",
    responses((status = 202, body = JobView, description = "Queued. It runs between deploys"),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn clean_images(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let job = enqueue(&state, &auth.username, &JobKind::CleanImages)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
