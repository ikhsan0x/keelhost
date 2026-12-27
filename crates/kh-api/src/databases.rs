//! The database and the Redis of an app (ADR-0019, ADR-0027). Creating,
//! changing and removing them are jobs. Passwords never leave the panel
//! through here: the app gets them in its environment.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kh_core::{JobKind, RiskLevel};
use kh_deploy::FileOp;
use kh_metrics::AlertKind;
use kh_metrics::alerts::alert_key;
use kh_protocol::{DatabaseEngine, EnsureVolume, ReadDump, RunCache, RunDatabase};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{latest_volumes, load, slug, template_of};
use crate::error::ErrorBody;
use crate::files::download;
use crate::jobs::{JobView, enqueue};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// An empty server takes about 50 MiB, and needs room to work.
const MIN_SIZE_MIB: u32 = 512;

/// Which database server an app has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Engine {
    #[default]
    Postgres,
    Mariadb,
}

impl From<Engine> for DatabaseEngine {
    fn from(e: Engine) -> Self {
        match e {
            Engine::Postgres => DatabaseEngine::Postgres,
            Engine::Mariadb => DatabaseEngine::Mariadb,
        }
    }
}

impl From<DatabaseEngine> for Engine {
    fn from(e: DatabaseEngine) -> Self {
        match e {
            DatabaseEngine::Postgres => Engine::Postgres,
            DatabaseEngine::Mariadb => Engine::Mariadb,
        }
    }
}

fn stored_engine(raw: &str) -> ApiResult<DatabaseEngine> {
    DatabaseEngine::parse(raw)
        .ok_or_else(|| ApiError::Internal(format!("unknown database engine {raw}")))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatabaseBody {
    /// Cannot change while the database exists. PostgreSQL if left out.
    #[serde(default)]
    pub(crate) engine: Engine,
    /// Size of its volume, at least 512. It can be made larger later.
    pub(crate) size_mib: u32,
    /// Memory limit (128 to 16384).
    pub(crate) memory_mib: u32,
}

fn check_memory(memory_mib: u32, range: &std::ops::RangeInclusive<u32>) -> ApiResult<()> {
    if range.contains(&memory_mib) {
        return Ok(());
    }
    Err(ApiError::bad(format!(
        "the memory limit must be {} to {} MiB",
        range.start(),
        range.end()
    )))
}

impl DatabaseBody {
    pub(crate) fn check(&self) -> ApiResult<()> {
        let max = *EnsureVolume::SIZE_MIB.end();
        if !(MIN_SIZE_MIB..=max).contains(&self.size_mib) {
            return Err(ApiError::bad(format!(
                "the size must be {MIN_SIZE_MIB} to {max} MiB"
            )));
        }
        check_memory(self.memory_mib, &RunDatabase::MEMORY_MIB)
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
    pub(crate) engine: Engine,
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
    let down = open_alert(state, AlertKind::DatabaseDown, slug)?;
    Ok(Some(DatabaseView {
        engine: stored_engine(&row.engine)?.into(),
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

/// What an open alert of this kind says about the app.
fn open_alert(state: &AppState, kind: AlertKind, slug: &str) -> ApiResult<Option<String>> {
    let key = alert_key(kind, Some(slug));
    let open = state.store.alerts(true, u32::MAX)?;
    Ok(open.into_iter().find(|a| a.key == key).map(|a| a.message))
}

/// Refuses a size that is not the one of the volume that is there, from
/// this database or an earlier one.
pub(crate) fn check_size(state: &AppState, slug: &str, size_mib: u32) -> ApiResult<()> {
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
        (status = 409, body = ErrorBody, description = "The size differs from that of the existing data, or the app has a database of the other engine")))]
pub(crate) async fn put_database(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<DatabaseBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    body.check()?;
    if let Some(row) = state.store.database(&app.slug)? {
        let have = stored_engine(&row.engine)?;
        if have != body.engine.into() {
            return Err(ApiError::Conflict(format!(
                "{} already has a {} database; remove it first",
                app.slug,
                have.as_str()
            )));
        }
    }
    if template_of(&app)?.is_some() && body.engine != Engine::Mariadb {
        return Err(ApiError::Conflict("WordPress needs MariaDB".into()));
    }
    check_size(&state, &app.slug, body.size_mib)?;
    let job = apply(&state, &auth, &app.slug, &body)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Saves a checked database and queues the job that makes it.
pub(crate) fn apply(
    state: &AppState,
    auth: &Caller,
    app: &str,
    body: &DatabaseBody,
) -> ApiResult<JobView> {
    let engine = DatabaseEngine::from(body.engine).as_str();
    state
        .store
        .put_database(app, engine, body.size_mib, body.memory_mib, state.now())?;
    let DatabaseBody {
        size_mib,
        memory_mib,
        ..
    } = body;
    state.audit(
        auth.actor(),
        "database.apply",
        app,
        &format!("{engine}, {size_mib} MiB, memory {memory_mib} MiB"),
    )?;
    enqueue(
        state,
        auth.actor(),
        &JobKind::ApplyDatabase { app: slug(app)? },
    )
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
    let job = enqueue(&state, &auth.username, &JobKind::RemoveDatabase { app })?;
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
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = with_database(&state, &raw)?;
    let job = enqueue(&state, auth.actor(), &JobKind::DumpDatabase { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(get, path = "/api/apps/{slug}/database/dump", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 200, body = crate::files::FileBytes, content_type = "application/octet-stream",
            description = "The newest dump: for pg_restore, or SQL from MariaDB"),
        (status = 404, body = ErrorBody, description = "No such app, or no dump yet"),
        (status = 409, body = ErrorBody, description = "The app has no database"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn download_dump(
    State(state): State<AppState>,
    auth: Caller,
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
    let engine = match state.store.database(slug.as_str())? {
        Some(row) => stored_engine(&row.engine)?,
        None => return Err(ApiError::NotFound),
    };
    let name = format!("{}.{}", slug.as_str(), engine.dump_extension());
    download(access, &name, op, || {
        state.audit(auth.actor(), "database.dump.read", slug.as_str(), "")
    })
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CacheBody {
    /// Memory limit of the container (32 to 16384). Redis stores up to
    /// three quarters of it.
    pub(crate) memory_mib: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CacheView {
    pub(crate) memory_mib: u32,
    /// When it first ran. Deployments from then on know its address.
    pub(crate) started_at: Option<i64>,
    /// Why it does not answer; absent while it does.
    pub(crate) down: Option<String>,
}

pub(crate) fn cache_view(state: &AppState, slug: &str) -> ApiResult<Option<CacheView>> {
    let Some(row) = state.store.cache(slug)? else {
        return Ok(None);
    };
    Ok(Some(CacheView {
        memory_mib: row.memory_mib,
        started_at: row.started_at,
        down: open_alert(state, AlertKind::CacheDown, slug)?,
    }))
}

#[utoipa::path(put, path = "/api/apps/{slug}/cache", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    request_body = CacheBody,
    responses((status = 202, body = JobView, description = "Queued. One that exists restarts empty, with the newest version"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn put_cache(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<CacheBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    check_memory(body.memory_mib, &RunCache::MEMORY_MIB)?;
    state
        .store
        .put_cache(&app.slug, body.memory_mib, state.now())?;
    let detail = format!("memory {} MiB", body.memory_mib);
    state.audit(auth.actor(), "cache.apply", &app.slug, &detail)?;
    let app = slug(&app.slug)?;
    let job = enqueue(&state, auth.actor(), &JobKind::ApplyCache { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(delete, path = "/api/apps/{slug}/cache", tag = "databases",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Queued"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no Redis")))]
pub(crate) async fn delete_cache(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let app = load(&state, &raw)?;
    if state.store.cache(&app.slug)?.is_none() {
        return Err(ApiError::Conflict("the app has no Redis".into()));
    }
    let app = slug(&app.slug)?;
    let job = enqueue(&state, &auth.username, &JobKind::RemoveCache { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
