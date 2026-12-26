//! Scheduled tasks and automatic deploys of an app (ADR-0018).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::cron::Cron;
use kh_core::{RiskLevel, Source};
use kh_deploy::TaskError;
use kh_protocol::{LogLine, LogStream, RunTask, TaskCommand};
use kh_store::schedules::{RunRow, ScheduleRow, ScheduleSettings};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{AppView, load, view};
use crate::error::ErrorBody;
use crate::push::{PushWebhookView, webhook_view};
use crate::runtime::LogLineView;
use crate::{ApiError, ApiResult, AppState};

const MAX_SCHEDULES: usize = 20;
const MAX_NAME: usize = 64;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskScheduleBody {
    /// 1 to 64 characters, unique within the app.
    pub(crate) name: String,
    /// Five fields in UTC: minute, hour, day of month, month, day of week.
    pub(crate) cron: String,
    /// The program and its arguments, at most 32. This is not a shell line:
    /// nothing is split, expanded or quoted. It is stored in plain text, so
    /// secrets belong in the app's environment.
    pub(crate) command: Vec<String>,
    /// The task is stopped after this long (10 to 3600).
    pub(crate) timeout_secs: u32,
    pub(crate) enabled: bool,
}

/// A checked [`TaskScheduleBody`].
struct Checked {
    name: String,
    cron: String,
    command: Vec<String>,
    timeout_secs: u32,
    next_run_at: Option<i64>,
}

impl TaskScheduleBody {
    fn check(self, now: i64) -> ApiResult<Checked> {
        let name = self.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
            return Err(ApiError::bad("the name must have 1 to 64 characters"));
        }
        let cron = Cron::parse(&self.cron).map_err(|e| ApiError::bad(e.to_string()))?;
        let command = TaskCommand::parse(self.command).map_err(ApiError::BadRequest)?;
        if !RunTask::TIMEOUT_SECS.contains(&self.timeout_secs) {
            return Err(ApiError::bad(format!(
                "the time limit must be {} to {} seconds",
                RunTask::TIMEOUT_SECS.start(),
                RunTask::TIMEOUT_SECS.end()
            )));
        }
        let fields: Vec<&str> = self.cron.split_ascii_whitespace().collect();
        Ok(Checked {
            name,
            cron: fields.join(" "),
            command: command.into(),
            timeout_secs: self.timeout_secs,
            next_run_at: self.enabled.then(|| cron.next_after(now)).flatten(),
        })
    }
}

impl Checked {
    fn settings(&self) -> ScheduleSettings<'_> {
        ScheduleSettings {
            name: &self.name,
            cron: &self.cron,
            command: &self.command,
            timeout_secs: self.timeout_secs,
            next_run_at: self.next_run_at,
        }
    }

    /// For the audit log. The arguments stay out of it.
    fn describe(&self) -> String {
        let program = self.command.first().map_or("", String::as_str);
        let off = if self.next_run_at.is_none() {
            " (off)"
        } else {
            ""
        };
        format!(
            "{}: {program} with {} argument(s) at {}{off}",
            self.name,
            self.command.len().saturating_sub(1),
            self.cron
        )
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TaskRunView {
    pub(crate) id: i64,
    /// manual or schedule.
    pub(crate) trigger: String,
    /// running, succeeded or failed.
    pub(crate) state: String,
    pub(crate) started_at: i64,
    pub(crate) finished_at: Option<i64>,
    pub(crate) exit_code: Option<i32>,
    /// Why it failed.
    pub(crate) error: Option<String>,
}

impl From<RunRow> for TaskRunView {
    fn from(r: RunRow) -> Self {
        Self {
            id: r.id,
            trigger: r.trigger,
            state: r.state,
            started_at: r.started_at,
            finished_at: r.finished_at,
            exit_code: r.exit_code,
            error: r.error,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TaskScheduleView {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) cron: String,
    pub(crate) command: Vec<String>,
    pub(crate) timeout_secs: u32,
    pub(crate) enabled: bool,
    /// Absent while it is off.
    pub(crate) next_run_at: Option<i64>,
    pub(crate) last_run: Option<TaskRunView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TaskRunOutput {
    #[serde(flatten)]
    pub(crate) run: TaskRunView,
    /// The end of what the task printed, oldest first. Values of the app's
    /// environment appear as `[NAME]`.
    pub(crate) lines: Vec<LogLineView>,
    /// True when it printed more than this.
    pub(crate) truncated: bool,
}

/// As the scheduler stores it.
#[derive(Debug, Default, Deserialize)]
struct StoredOutput {
    lines: Vec<LogLine>,
    truncated: bool,
}

fn schedule_view(state: &AppState, row: ScheduleRow) -> ApiResult<TaskScheduleView> {
    let last_run = state.store.runs(row.id, 1)?.pop().map(Into::into);
    Ok(TaskScheduleView {
        id: row.id,
        name: row.name,
        cron: row.cron,
        command: row.command,
        timeout_secs: row.timeout_secs,
        enabled: row.enabled,
        next_run_at: row.next_run_at,
        last_run,
    })
}

/// The schedule, if it belongs to the app in the path.
fn find(state: &AppState, raw: &str, id: i64) -> ApiResult<ScheduleRow> {
    let app = load(state, raw)?;
    state
        .store
        .schedule(id)?
        .filter(|s| s.app_slug == app.slug)
        .ok_or(ApiError::NotFound)
}

#[utoipa::path(get, path = "/api/apps/{slug}/schedules", tag = "schedules",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 200, body = Vec<TaskScheduleView>), (status = 404, body = ErrorBody)))]
pub(crate) async fn list_schedules(
    State(state): State<AppState>,
    _auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<Json<Vec<TaskScheduleView>>> {
    let app = load(&state, &raw)?;
    let rows = state.store.schedules(&app.slug)?;
    let views: ApiResult<_> = rows.into_iter().map(|s| schedule_view(&state, s)).collect();
    Ok(Json(views?))
}

#[utoipa::path(post, path = "/api/apps/{slug}/schedules", tag = "schedules",
    params(("slug" = String, Path, description = "App slug")),
    request_body = TaskScheduleBody,
    responses((status = 201, body = TaskScheduleView),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The name is taken, or the app has 20 schedules")))]
pub(crate) async fn create_schedule(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<TaskScheduleBody>,
) -> ApiResult<(StatusCode, Json<TaskScheduleView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = load(&state, &raw)?;
    let new = body.check(state.now())?;
    if state.store.schedules(&app.slug)?.len() >= MAX_SCHEDULES {
        return Err(ApiError::Conflict(format!(
            "an app has at most {MAX_SCHEDULES} schedules"
        )));
    }
    let id = state
        .store
        .create_schedule(&app.slug, &new.settings(), state.now())?;
    state.audit(auth.actor(), "schedule.create", &app.slug, &new.describe())?;
    let row = find(&state, &raw, id)?;
    Ok((StatusCode::CREATED, Json(schedule_view(&state, row)?)))
}

#[utoipa::path(put, path = "/api/apps/{slug}/schedules/{id}", tag = "schedules",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Schedule")),
    request_body = TaskScheduleBody,
    responses((status = 200, body = TaskScheduleView, description = "A run that is under way is not changed"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The name is taken")))]
pub(crate) async fn update_schedule(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
    Json(body): Json<TaskScheduleBody>,
) -> ApiResult<Json<TaskScheduleView>> {
    auth.require(RiskLevel::Medium, state.now())?;
    let old = find(&state, &raw, id)?;
    let new = body.check(state.now())?;
    if !state
        .store
        .update_schedule(id, &new.settings(), state.now())?
    {
        return Err(ApiError::NotFound);
    }
    state.audit(
        auth.actor(),
        "schedule.update",
        &old.app_slug,
        &new.describe(),
    )?;
    let row = find(&state, &raw, id)?;
    Ok(Json(schedule_view(&state, row)?))
}

#[utoipa::path(delete, path = "/api/apps/{slug}/schedules/{id}", tag = "schedules",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Schedule")),
    responses((status = 204, description = "Deleted with its history; a run that is under way ends by itself"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn delete_schedule(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let old = find(&state, &raw, id)?;
    state.audit(auth.actor(), "schedule.delete", &old.app_slug, &old.name)?;
    state.store.delete_schedule(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/apps/{slug}/schedules/{id}/run", tag = "schedules",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Schedule")),
    responses((status = 202, body = TaskRunView, description = "Started"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Nothing is deployed, or it is running already")))]
pub(crate) async fn run_schedule(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
) -> ApiResult<(StatusCode, Json<TaskRunView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = find(&state, &raw, id)?;
    let tasks = state
        .tasks
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("tasks are not available".into()))?;
    state.audit(auth.actor(), "schedule.run", &row.app_slug, &row.name)?;
    let run = tasks.start_now(id).map_err(|e| match e {
        TaskError::NotFound => ApiError::NotFound,
        TaskError::NothingLive | TaskError::AlreadyRunning => ApiError::Conflict(e.to_string()),
        TaskError::Store(e) => e.into(),
    })?;
    let (run, _) = state.store.run_output(run)?.ok_or(ApiError::NotFound)?;
    Ok((StatusCode::ACCEPTED, Json(run.into())))
}

#[utoipa::path(get, path = "/api/apps/{slug}/schedules/{id}/runs", tag = "schedules",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Schedule")),
    responses((status = 200, body = Vec<TaskRunView>, description = "The last 30, newest first"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn list_runs(
    State(state): State<AppState>,
    _auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
) -> ApiResult<Json<Vec<TaskRunView>>> {
    find(&state, &raw, id)?;
    let runs = state.store.runs(id, kh_store::schedules::KEEP_RUNS)?;
    Ok(Json(runs.into_iter().map(Into::into).collect()))
}

#[utoipa::path(get, path = "/api/apps/{slug}/schedules/{id}/runs/{run}", tag = "schedules",
    params(("slug" = String, Path, description = "App slug"),
        ("id" = i64, Path, description = "Schedule"),
        ("run" = i64, Path, description = "Run")),
    responses((status = 200, body = TaskRunOutput), (status = 404, body = ErrorBody)))]
pub(crate) async fn get_run(
    State(state): State<AppState>,
    _auth: Caller,
    Path((raw, id, run)): Path<(String, i64, i64)>,
) -> ApiResult<Json<TaskRunOutput>> {
    find(&state, &raw, id)?;
    let (run, output) = state
        .store
        .run_output(run)?
        .filter(|(r, _)| r.schedule_id == id)
        .ok_or(ApiError::NotFound)?;
    let output: StoredOutput = output
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| ApiError::Internal(format!("stored output: {e}")))?
        .unwrap_or_default();
    Ok(Json(TaskRunOutput {
        run: run.into(),
        lines: output
            .lines
            .into_iter()
            .map(|l| LogLineView {
                at: l.at,
                stderr: l.stream == LogStream::Stderr,
                text: l.text,
            })
            .collect(),
        truncated: output.truncated,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AutoDeployBody {
    pub(crate) enabled: bool,
}

/// Whether new commits deploy by themselves, and how the last look went.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AutoDeployView {
    pub(crate) enabled: bool,
    pub(crate) checked_at: Option<i64>,
    /// Why the last look for new commits failed.
    pub(crate) error: Option<String>,
    /// What the Git host calls after a push, if it was set up.
    pub(crate) webhook: Option<PushWebhookView>,
}

/// `None` for an app that does not come from Git.
pub(crate) fn auto_deploy_view(
    state: &AppState,
    slug: &str,
    source: &Source,
) -> ApiResult<Option<AutoDeployView>> {
    if !source.is_git() {
        return Ok(None);
    }
    let row = state.store.auto_deploy(slug)?;
    Ok(Some(AutoDeployView {
        enabled: row.enabled,
        checked_at: row.checked_at,
        error: row.error,
        webhook: webhook_view(state, slug)?,
    }))
}

#[utoipa::path(put, path = "/api/apps/{slug}/auto-deploy", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = AutoDeployBody,
    responses((status = 200, body = AppView, description = "While on, the branch is looked at every 5 minutes, and when the webhook reports a push"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app does not come from Git")))]
pub(crate) async fn put_auto_deploy(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<AutoDeployBody>,
) -> ApiResult<Json<AppView>> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let app = view(&state, row)?;
    if app.auto_deploy.is_none() {
        return Err(ApiError::Conflict(
            "only an app from a Git repository can deploy new commits".into(),
        ));
    }
    state.store.set_auto_deploy(&app.slug, body.enabled)?;
    let detail = if body.enabled { "on" } else { "off" };
    state.audit(auth.actor(), "app.auto_deploy.set", &app.slug, detail)?;
    Ok(Json(view(&state, load(&state, &raw)?)?))
}
