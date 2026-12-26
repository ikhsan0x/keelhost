//! The PostgreSQL database of an app (ADR-0019). Creating, changing and
//! removing it are jobs. The password never leaves the panel through here:
//! the app gets it in its environment.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kh_core::{JobKind, RiskLevel};
use kh_deploy::FileOp;
use kh_metrics::AlertKind;
use kh_metrics::alerts::alert_key;
use kh_protocol::{EnsureVolume, ReadDump, RunDatabase};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::apps::{latest_volumes, load, slug};
use crate::error::ErrorBody;
use crate::files::download;
use crate::jobs::{JobView, enqueue};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// An empty server takes about 50 MiB, and needs room to work.
const MIN_SIZE_MIB: u32 = 512;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatabaseBody {
    /// Size of its volume, at least 512. It can be made larger later.
    pub(crate) size_mib: u32,
    /// Memory limit (128 to 16384).
    pub(crate) memory_mib: u32,
}

impl DatabaseBody {
    fn check(&self) -> ApiResult<()> {
        let max = *EnsureVolume::SIZE_MIB.end();
        if !(MIN_SIZE_MIB..=max).contains(&self.size_mib) {
            return Err(ApiError::bad(format!(
                "the size must be {MIN_SIZE_MIB} to {max} MiB"
            )));
        }
        let memory = RunDatabase::MEMORY_MIB;
        if !memory.contains(&self.memory_mib) {
            return Err(ApiError::bad(format!(
                "the memory limit must be {} to {} MiB",
                memory.start(),
                memory.end()
            )));
        }
        Ok(())
    }
}

/// The newest dump on this server, which can be downloaded.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DumpView {
    pub(crate) at: i64,
    pub(crate) bytes: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DatabaseView {
    pub(crate) size_mib: u32,
    pub(crate) memory_mib: u32,
    /// When it first ran. Deployments from then on know its address.
    pub(crate) started_at: Option<i64>,
    /// Why it does not answer; absent while it does.
    pub(crate) down: Option<String>,
    pub(crate) used_bytes: Option<u64>,
    pub(crate) dump: Option<DumpView>,
    /// Why the last attempt to dump failed.
    pub(crate) dump_error: Option<String>,
}

pub(crate) fn database_view(state: &AppState, slug: &str) -> ApiResult<Option<DatabaseView>> {
    let Some(row) = state.store.database(slug)? else {
        return Ok(None);
    };
    let used_bytes = latest_volumes(state)?
        .into_iter()
        .find(|u| u.app == slug && u.database)
        .and_then(|u| u.used_bytes);
    let key = alert_key(AlertKind::DatabaseDown, Some(slug));
    let down = state
        .store
        .alerts(true, u32::MAX)?
        .into_iter()
        .find(|a| a.key == key)
        .map(|a| a.message);
    Ok(Some(DatabaseView {
        size_mib: row.size_mib,
        memory_mib: row.memory_mib,
        started_at: row.started_at,
        down,
        used_bytes,
        dump: row
            .dumped_at
            .zip(row.dump_bytes)
            .map(|(at, bytes)| DumpView { at, bytes }),
        dump_error: row.dump_error,
    }))
}

/// Refuses a size that is not the one of the volume that is there, from
/// this database or an earlier one.
fn check_size(state: &AppState, slug: &str, size_mib: u32) -> ApiResult<()> {
    let have = match state.store.database(slug)? {
        Some(row) => Some(u64::from(row.size_mib)),
        None => latest_volumes(state)?
            .into_iter()
            .find(|u| u.app == slug && u.database)
            .map(|u| u.size_bytes >> 20),
    };
    match have {
        Some(have) if have != u64::from(size_mib) => Err(ApiError::Conflict(format!(
            "the data of {slug}'s database is on a volume of {have} MiB; ask for that size, and make it larger afterwards"
        ))),
        _ => Ok(()),
    }
}

#[utoipa::path(put, path = "/api/apps/{slug}/database", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    request_body = DatabaseBody,
    responses((status = 202, body = JobView, description = "Queued. One that exists restarts with the newest minor version"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The size differs from that of the existing data")))]
pub(crate) async fn put_database(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(body): Json<DatabaseBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    body.check()?;
    check_size(&state, &app.slug, body.size_mib)?;
    state
        .store
        .put_database(&app.slug, body.size_mib, body.memory_mib, state.now())?;
    state.audit(
        &auth.username,
        "database.apply",
        &app.slug,
        &format!("{} MiB, memory {} MiB", body.size_mib, body.memory_mib),
    )?;
    let kind = JobKind::ApplyDatabase {
        app: slug(&app.slug)?,
    };
    let job = enqueue(&state, &auth, &kind)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// The app's slug, if it has a database.
fn with_database(state: &AppState, raw: &str) -> ApiResult<kh_core::AppSlug> {
    let app = load(state, raw)?;
    if state.store.database(&app.slug)?.is_none() {
        return Err(ApiError::Conflict("the app has no database".into()));
    }
    slug(&app.slug)
}

#[utoipa::path(delete, path = "/api/apps/{slug}/database", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued. The volume with the data is kept"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no database")))]
pub(crate) async fn delete_database(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let app = with_database(&state, &raw)?;
    let job = enqueue(&state, &auth, &JobKind::RemoveDatabase { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(post, path = "/api/apps/{slug}/database/dump", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued. Replaces the last dump"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no database")))]
pub(crate) async fn make_dump(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = with_database(&state, &raw)?;
    let job = enqueue(&state, &auth, &JobKind::DumpDatabase { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(get, path = "/api/apps/{slug}/database/dump", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 200, body = crate::files::FileBytes, content_type = "application/octet-stream",
            description = "The newest dump, for pg_restore"),
        (status = 404, body = ErrorBody, description = "No such app, or no dump yet"),
        (status = 409, body = ErrorBody, description = "The app has no database"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn download_dump(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<Response> {
    let slug = with_database(&state, &raw)?;
    let app = kh_deploy::app_name(&slug).map_err(|e| ApiError::bad(e.to_string()))?;
    let access = state
        .files
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("dumps are not available".into()))?
        .access
        .clone();
    let op = move |offset| {
        FileOp::ReadDump(ReadDump {
            app: app.clone(),
            offset,
        })
    };
    let name = format!("{}.dump", slug.as_str());
    download(access, &name, op, || {
        state.audit(&auth.username, "database.dump.read", slug.as_str(), "")
    })
    .await
}
