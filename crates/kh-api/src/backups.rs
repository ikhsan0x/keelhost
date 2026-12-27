//! Off-site backups: the S3/R2 target, the schedule, runs and snapshots.
//! Secrets go in and never come back out. The panel itself is restored on
//! the host with `keel restore`, not through the API. The files of an app
//! can be put back here (ADR-0023).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::backup::{BackupTarget, Retention, Schedule, TargetFields};
use kh_core::{JobKind, RiskLevel};
use kh_deploy::backup::{Activity, BackupError, Backups, RepositoryState, is_snapshot_id};
use kh_store::backups::{BackupRun, BackupTrigger, VolumeBackup};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{load, slug};
use crate::error::ErrorBody;
use crate::jobs::{JobView, enqueue};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

impl From<BackupError> for ApiError {
    fn from(e: BackupError) -> Self {
        match e {
            BackupError::Busy(_) => ApiError::Conflict(e.to_string()),
            BackupError::NotConfigured
            | BackupError::Invalid(_)
            | BackupError::WrongPassword
            | BackupError::RepositoryExists
            | BackupError::NoRepository => ApiError::bad(e.to_string()),
            BackupError::Unreachable(_)
            | BackupError::Restic(_)
            | BackupError::Timeout(_)
            | BackupError::Helper(_)
            | BackupError::Interrupted => ApiError::Upstream(e.to_string()),
            BackupError::Store(s) => s.into(),
            BackupError::Io(_) | BackupError::Secret(_) => ApiError::Internal(e.to_string()),
        }
    }
}

fn service(state: &AppState) -> ApiResult<&Arc<Backups>> {
    state
        .backups
        .as_ref()
        .ok_or_else(|| ApiError::Internal("backups are not available in this build".into()))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TargetView {
    pub endpoint: String,
    pub bucket: String,
    pub prefix: Option<String>,
    pub region: Option<String>,
    pub access_key_id: String,
}

impl From<BackupTarget> for TargetView {
    fn from(t: BackupTarget) -> Self {
        let f = TargetFields::from(t);
        Self {
            endpoint: f.endpoint,
            bucket: f.bucket,
            prefix: f.prefix,
            region: f.region,
            access_key_id: f.access_key_id,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScheduleBody {
    /// One backup a day.
    pub enabled: bool,
    pub keep_daily: u16,
    pub keep_weekly: u16,
    pub keep_monthly: u16,
}

impl From<Schedule> for ScheduleBody {
    fn from(s: Schedule) -> Self {
        Self {
            enabled: s.enabled,
            keep_daily: s.retention.daily,
            keep_weekly: s.retention.weekly,
            keep_monthly: s.retention.monthly,
        }
    }
}

/// How one app's volume fared in a backup.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct VolumeRunView {
    pub app: String,
    /// `None` if it could not be backed up; `note` says why.
    pub snapshot_id: Option<String>,
    pub files: i64,
    pub bytes: i64,
    pub bytes_added: i64,
    /// Nothing could write to the volume while it was read.
    pub consistent: bool,
    /// What went wrong, or which files were left out.
    pub note: Option<String>,
}

impl From<VolumeBackup> for VolumeRunView {
    fn from(v: VolumeBackup) -> Self {
        Self {
            app: v.app,
            snapshot_id: v.snapshot_id,
            files: v.files,
            bytes: v.bytes,
            bytes_added: v.bytes_added,
            consistent: v.consistent,
            note: v.note,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RunView {
    pub id: i64,
    /// `manual` or `schedule`.
    pub trigger: String,
    /// `running`, `succeeded` or `failed`.
    pub state: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub snapshot_id: Option<String>,
    pub bytes_added: Option<i64>,
    pub files: Option<i64>,
    pub error: Option<String>,
    /// The files of the apps, added one app at a time.
    pub volumes: Vec<VolumeRunView>,
}

impl RunView {
    fn new(r: BackupRun, volumes: Vec<VolumeBackup>) -> Self {
        Self {
            id: r.id,
            trigger: r.trigger,
            state: r.state,
            started_at: r.started_at,
            finished_at: r.finished_at,
            snapshot_id: r.snapshot_id,
            bytes_added: r.bytes_added,
            files: r.files,
            error: r.error,
            volumes: volumes.into_iter().map(VolumeRunView::from).collect(),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BackupOverview {
    /// `None` until a target is set. The secret key and the repository
    /// password are never returned.
    pub target: Option<TargetView>,
    pub schedule: ScheduleBody,
    pub running: bool,
    /// The files of an app are being put back. No backup runs meanwhile.
    pub restoring: bool,
    pub last_success_at: Option<i64>,
    /// Newest first.
    pub runs: Vec<RunView>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetBody {
    /// `https://host[:port]` of the S3-compatible service.
    pub endpoint: String,
    pub bucket: String,
    /// Folder inside the bucket; use one per server.
    pub prefix: Option<String>,
    /// Region, when the provider needs one (`auto` on R2).
    pub region: Option<String>,
    pub access_key_id: String,
    pub secret_access_key: String,
    /// Encrypts every backup; needed to restore on a new server. Keep it
    /// somewhere safe outside this server: it is never shown again.
    pub password: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TargetSaved {
    /// Whether a new repository was created or an existing one opened.
    #[schema(value_type = String, example = "created")]
    pub repository: RepositoryState,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RunStarted {
    pub run_id: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SnapshotView {
    pub id: String,
    /// When the backup ran (RFC 3339, as restic reports it).
    pub time: String,
}

/// One app's files at one time.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct VolumeSnapshotView {
    pub id: String,
    /// When the backup ran (RFC 3339, as restic reports it).
    pub time: String,
    pub app: String,
    /// The app exists and has a volume to put the files in.
    pub restorable: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreBody {
    /// The snapshot's full id.
    pub snapshot: String,
    /// Delete the current files before the backup is read, for a volume
    /// without room for both. If the restore fails then, they are gone.
    pub delete_first: bool,
}

#[utoipa::path(get, path = "/api/backups", tag = "backups",
    responses((status = 200, body = BackupOverview), (status = 401, body = ErrorBody)))]
pub(crate) async fn backup_overview(
    State(state): State<AppState>,
    _auth: Caller,
) -> ApiResult<Json<BackupOverview>> {
    let backups = service(&state)?;
    let runs = state.store.backup_runs(20)?;
    let runs = runs.into_iter().map(|r| -> ApiResult<_> {
        let volumes = state.store.volume_backups(r.id)?;
        Ok(RunView::new(r, volumes))
    });
    let activity = backups.activity();
    Ok(Json(BackupOverview {
        target: backups.target()?.map(TargetView::from),
        schedule: backups.schedule()?.into(),
        running: activity == Some(Activity::Backup),
        restoring: activity == Some(Activity::Restore),
        last_success_at: state
            .store
            .last_successful_backup()?
            .and_then(|r| r.finished_at),
        runs: runs.collect::<ApiResult<_>>()?,
    }))
}

#[utoipa::path(put, path = "/api/backups/target", tag = "backups", request_body = TargetBody,
    responses((status = 200, body = TargetSaved, description = "Checked with restic and stored encrypted"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(crate) async fn put_backup_target(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<TargetBody>,
) -> ApiResult<Json<TargetSaved>> {
    auth.require(RiskLevel::High, state.now())?;
    let backups = service(&state)?;
    let target = BackupTarget::new(TargetFields {
        endpoint: req.endpoint,
        bucket: req.bucket,
        prefix: req.prefix,
        region: req.region,
        access_key_id: req.access_key_id,
    })
    .map_err(|e| ApiError::bad(e.to_string()))?;
    let detail = target.repository();
    let repository = backups
        .configure(target, req.secret_access_key.trim(), &req.password)
        .await?;
    state.audit(&auth.username, "backup.target.set", "", &detail)?;
    Ok(Json(TargetSaved { repository }))
}

#[utoipa::path(delete, path = "/api/backups/target", tag = "backups",
    responses((status = 204, description = "Target forgotten; the bucket is left as it is"),
        (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(crate) async fn delete_backup_target(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    service(&state)?.remove_target()?;
    state.audit(&auth.username, "backup.target.delete", "", "")?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(put, path = "/api/backups/schedule", tag = "backups", request_body = ScheduleBody,
    responses((status = 204), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn put_backup_schedule(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<ScheduleBody>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let schedule = Schedule {
        enabled: req.enabled,
        retention: Retention {
            daily: req.keep_daily,
            weekly: req.keep_weekly,
            monthly: req.keep_monthly,
        },
    };
    service(&state)?.set_schedule(schedule)?;
    let detail = format!(
        "enabled={} keep {}d/{}w/{}m",
        req.enabled, req.keep_daily, req.keep_weekly, req.keep_monthly
    );
    state.audit(&auth.username, "backup.schedule", "", &detail)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/backups/run", tag = "backups",
    responses((status = 202, body = RunStarted), (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(crate) async fn run_backup(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<(StatusCode, Json<RunStarted>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let run_id = service(&state)?.start(BackupTrigger::Manual)?;
    state.audit(auth.actor(), "backup.run", &run_id.to_string(), "")?;
    Ok((StatusCode::ACCEPTED, Json(RunStarted { run_id })))
}

#[utoipa::path(get, path = "/api/backups/snapshots", tag = "backups",
    responses((status = 200, body = Vec<SnapshotView>, description = "Newest first"),
        (status = 400, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(crate) async fn list_snapshots(
    State(state): State<AppState>,
    _auth: Caller,
) -> ApiResult<Json<Vec<SnapshotView>>> {
    let list = service(&state)?.snapshots().await?;
    Ok(Json(
        list.into_iter()
            .map(|s| SnapshotView {
                id: s.id,
                time: s.time,
            })
            .collect(),
    ))
}

#[utoipa::path(get, path = "/api/backups/volumes", tag = "backups",
    responses((status = 200, body = Vec<VolumeSnapshotView>, description = "Newest first"),
        (status = 400, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(crate) async fn list_volume_snapshots(
    State(state): State<AppState>,
    _auth: Caller,
) -> ApiResult<Json<Vec<VolumeSnapshotView>>> {
    let list = service(&state)?.volume_snapshots().await?;
    let mut restorable = std::collections::BTreeMap::new();
    let mut views = Vec::with_capacity(list.len());
    for s in list {
        let Some(app) = s.volume_app().map(|a| a.as_str().to_owned()) else {
            continue;
        };
        if !restorable.contains_key(&app) {
            let row = state.store.app(&app)?;
            restorable.insert(app.clone(), row.is_some_and(|r| r.volume.is_some()));
        }
        views.push(VolumeSnapshotView {
            restorable: restorable[&app],
            id: s.id,
            time: s.time,
            app,
        });
    }
    Ok(Json(views))
}

#[utoipa::path(post, path = "/api/apps/{slug}/volume/restore", tag = "backups",
    params(("slug" = String, Path, description = "App slug")), request_body = RestoreBody,
    responses((status = 202, body = JobView, description = "Queued. The app is stopped until its files are in place"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app has no volume, or a backup or another restore is running")))]
pub(crate) async fn restore_volume(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(req): Json<RestoreBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let backups = service(&state)?;
    let app = load(&state, &raw)?;
    if !is_snapshot_id(&req.snapshot) {
        return Err(ApiError::bad("that is not a snapshot id"));
    }
    if app.volume.is_none() {
        return Err(ApiError::Conflict("the app has no volume".into()));
    }
    if backups.target()?.is_none() {
        return Err(BackupError::NotConfigured.into());
    }
    if let Some(activity) = backups.activity() {
        return Err(BackupError::Busy(activity).into());
    }
    let live = state.store.live_deployment(&app.slug)?;
    let kind = JobKind::RestoreVolume {
        app: slug(&app.slug)?,
        snapshot: req.snapshot,
        delete_first: req.delete_first,
        start_after: live.is_some() && !app.stopped,
    };
    let job = enqueue(&state, &auth.username, &kind)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
