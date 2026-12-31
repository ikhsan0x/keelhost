//! From requested steps to a plan the owner can approve.
//!
//! [`resolve`] is the only way from a [`StepRequest`] to a `PlanStep`. It
//! runs when a plan is proposed and again when it is approved, so what
//! starts still fits the server.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_ai::StepRequest;
use kh_core::{Plan, PlanStep, RiskLevel};
use kh_policy::Approval;
use kh_store::assistant::{NewPlan, Origin, PlanRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// Fewer than `Plan` allows: more than this is not a fix but a project.
const MAX_STEPS: usize = 5;
/// A proposal rests on what the server looked like then.
pub(super) const GOOD_FOR_SECS: i64 = 60 * 60;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PlanView {
    pub(crate) id: i64,
    /// runbook or ai.
    pub(crate) origin: String,
    /// Position of the finding this belongs to, for a runbook's plan.
    pub(crate) finding: Option<u32>,
    /// Written by whoever proposed it. What counts is `steps`.
    pub(crate) summary: String,
    /// What will happen, in order, in Keelhost's own words.
    pub(crate) steps: Vec<String>,
    /// low, medium or high.
    pub(crate) risk: &'static str,
    /// Send it back to approve exactly this plan.
    pub(crate) plan_hash: String,
    /// proposed, running, succeeded, failed, dismissed or expired.
    pub(crate) state: String,
    /// How many steps are done.
    pub(crate) steps_done: u32,
    pub(crate) approved_by: Option<String>,
    pub(crate) error: Option<String>,
}

fn risk_name(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::Read | RiskLevel::Low => "low",
        RiskLevel::Medium => "medium",
        RiskLevel::High => "high",
    }
}

fn describe(step: &PlanStep) -> String {
    match step {
        PlanStep::RestartApp { app } => format!("Restart {app}. It is down for a few seconds."),
        PlanStep::Redeploy { app } => format!(
            "Deploy {app} again. Its source is fetched again, so a newer version can go live."
        ),
        PlanStep::Rollback { app, to_deployment } => {
            format!("Go back to the version of {app} from deployment {to_deployment}.")
        }
        PlanStep::ApplyRoute { app, domains } => format!(
            "Set up DNS and HTTPS for the domains of {app} again: {}.",
            domains.join(", ")
        ),
        PlanStep::ScaleMemory { app, limit_mib } => {
            format!("Set the memory limit of {app} to {limit_mib} MiB.")
        }
    }
}

fn parse(row: &PlanRow) -> ApiResult<Plan> {
    serde_json::from_str(&row.plan_json)
        .map_err(|e| ApiError::Internal(format!("stored plan {}: {e}", row.id)))
}

fn expired(row: &PlanRow, now: i64) -> bool {
    row.state == "proposed" && now - row.created_at > GOOD_FOR_SECS
}

pub(super) fn view(row: PlanRow, now: i64) -> ApiResult<PlanView> {
    let plan = parse(&row)?;
    Ok(PlanView {
        state: if expired(&row, now) {
            "expired".into()
        } else {
            row.state
        },
        id: row.id,
        origin: row.origin,
        finding: row.finding,
        steps: plan.steps.iter().map(describe).collect(),
        risk: risk_name(plan.risk()),
        summary: plan.summary,
        plan_hash: row.plan_hash,
        steps_done: row.step,
        approved_by: row.approved_by,
        error: row.error,
    })
}

/// Checks requested steps against the server as it is. The error is plain
/// text for whoever asked, the model included.
pub(super) fn resolve(state: &AppState, steps: &[StepRequest]) -> Result<Vec<PlanStep>, ApiError> {
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(ApiError::bad(format!("a plan has 1 to {MAX_STEPS} steps")));
    }
    steps
        .iter()
        .enumerate()
        .map(|(i, step)| resolve_one(state, step, &steps[i + 1..]))
        .collect()
}

pub(super) fn no_such_app(slug: &str) -> ApiError {
    ApiError::bad(format!("there is no app named {slug}"))
}

fn resolve_one(state: &AppState, step: &StepRequest, later: &[StepRequest]) -> ApiResult<PlanStep> {
    let app = step.app().clone();
    let slug = app.as_str();
    let row = state.store.app(slug)?.ok_or_else(|| no_such_app(slug))?;
    if row.stopped {
        return Err(ApiError::bad(format!(
            "the owner stopped {slug}; only they can start it, on its page"
        )));
    }
    let needs_live = || match state.store.live_deployment(slug) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(ApiError::bad(format!("{slug} has no live deployment"))),
        Err(e) => Err(e.into()),
    };
    Ok(match step {
        StepRequest::Restart { .. } => {
            needs_live()?;
            PlanStep::RestartApp { app }
        }
        StepRequest::Redeploy { .. } => PlanStep::Redeploy { app },
        StepRequest::Rollback { to_deployment, .. } => {
            let id = i64::try_from(*to_deployment).unwrap_or(-1);
            let ok = state
                .store
                .deployment(id)?
                .is_some_and(|d| d.app_slug == slug && d.can_roll_back());
            if !ok {
                return Err(ApiError::bad(format!(
                    "{slug} cannot go back to deployment {to_deployment}: only a version that was live and has been replaced can run again"
                )));
            }
            PlanStep::Rollback {
                app,
                to_deployment: *to_deployment,
            }
        }
        StepRequest::ReapplyRoute { .. } => {
            needs_live()?;
            PlanStep::ApplyRoute {
                app,
                domains: row.domains,
            }
        }
        StepRequest::SetMemory { memory_mib, .. } => {
            check_memory(state, *memory_mib)?;
            let applied = later.iter().any(
                |s| matches!(s, StepRequest::Redeploy { app: a } | StepRequest::Rollback { app: a, .. } if *a == app),
            );
            if !applied {
                return Err(ApiError::bad(
                    "a new memory limit only counts after a redeploy; add that step",
                ));
            }
            PlanStep::ScaleMemory {
                app,
                limit_mib: *memory_mib,
            }
        }
    })
}

fn check_memory(state: &AppState, memory_mib: u32) -> ApiResult<()> {
    let server = state
        .metrics
        .latest_host()?
        .map_or(u64::MAX, |h| h.mem_total >> 20);
    if !(64..=16384).contains(&memory_mib) || u64::from(memory_mib) > server {
        return Err(ApiError::bad(
            "the memory limit must be 64 to 16384 MiB and no more than the server has",
        ));
    }
    Ok(())
}

/// The request a stored step came from.
fn request(step: &PlanStep) -> StepRequest {
    match step.clone() {
        PlanStep::RestartApp { app } => StepRequest::Restart { app },
        PlanStep::Redeploy { app } => StepRequest::Redeploy { app },
        PlanStep::Rollback { app, to_deployment } => StepRequest::Rollback { app, to_deployment },
        PlanStep::ApplyRoute { app, .. } => StepRequest::ReapplyRoute { app },
        PlanStep::ScaleMemory { app, limit_mib } => StepRequest::SetMemory {
            app,
            memory_mib: limit_mib,
        },
    }
}

/// Stores a plan for the owner to look at.
pub(super) fn propose(
    state: &AppState,
    run_id: i64,
    origin: Origin,
    finding: Option<u32>,
    summary: &str,
    steps: &[StepRequest],
) -> ApiResult<i64> {
    let steps = resolve(state, steps)?;
    let internal = |e: String| ApiError::Internal(e);
    let plan = Plan::new(summary, steps).map_err(|e| internal(e.to_string()))?;
    let plan_json = serde_json::to_string(&plan).map_err(|e| internal(e.to_string()))?;
    let plan_hash = kh_policy::plan_hash(&plan).map_err(|e| internal(e.to_string()))?;
    let new = NewPlan {
        run_id,
        origin,
        finding,
        plan_json: &plan_json,
        plan_hash: &plan_hash,
    };
    Ok(state.store.add_plan(&new, state.now())?)
}

fn load(state: &AppState, id: i64) -> ApiResult<PlanRow> {
    state.store.plan(id)?.ok_or(ApiError::NotFound)
}

fn no_longer_waiting() -> ApiError {
    ApiError::Conflict("this plan is no longer waiting for an answer".into())
}

/// Everything about a plan that can have changed since it was shown.
fn still_good(state: &AppState, row: &PlanRow, plan: &Plan, shown_hash: &str) -> ApiResult<()> {
    if row.state != "proposed" {
        return Err(no_longer_waiting());
    }
    if expired(row, state.now()) {
        return Err(ApiError::Conflict(
            "this plan is more than an hour old; check again to get a new one".into(),
        ));
    }
    let hash = kh_policy::plan_hash(plan).map_err(|e| ApiError::Internal(e.to_string()))?;
    if shown_hash != row.plan_hash || hash != row.plan_hash {
        return Err(ApiError::Conflict(
            "this is not the plan you were shown; reload the page".into(),
        ));
    }
    if row.origin == Origin::Ai.as_str() && !state.store.ai_enabled()? {
        return Err(ApiError::Conflict("the AI is turned off".into()));
    }
    let requests: Vec<StepRequest> = plan.steps.iter().map(request).collect();
    match resolve(state, &requests) {
        Ok(steps) if steps == plan.steps => Ok(()),
        Ok(_) => Err(ApiError::Conflict(
            "the app has changed since; check again to get a new plan".into(),
        )),
        Err(ApiError::BadRequest(why)) => Err(ApiError::Conflict(why)),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovePlan {
    /// `plan_hash` of the plan as it was shown.
    pub(crate) plan_hash: String,
}

#[utoipa::path(post, path = "/api/assistant/plans/{id}/approve", tag = "assistant",
    params(("id" = i64, Path, description = "Plan id")), request_body = ApprovePlan,
    responses((status = 202, body = PlanView, description = "Its steps run one after the other"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Not waiting any more, too old, or it no longer fits the server")))]
pub(crate) async fn approve_plan(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<i64>,
    Json(body): Json<ApprovePlan>,
) -> ApiResult<(StatusCode, Json<PlanView>)> {
    let row = load(&state, id)?;
    let plan = parse(&row)?;
    // Never less than the buttons for the same steps ask for.
    auth.require(plan.risk().max(RiskLevel::Medium), state.now())?;
    still_good(&state, &row, &plan, &body.plan_hash)?;
    let now = u64::try_from(state.now()).map_err(|e| ApiError::Internal(e.to_string()))?;
    let approval = Approval::grant(&plan, &auth.user_id.to_string(), now)
        .and_then(|a| {
            serde_json::to_string(&a)
                .map_err(|e| kh_policy::PolicyError::Canonicalize(e.to_string()))
        })
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let steps: Vec<String> = plan.steps.iter().map(describe).collect();
    // Recorded first: nothing may start that is not in the audit log.
    state.audit(
        &auth.username,
        "plan.approve",
        &id.to_string(),
        &format!("{} plan: {}", row.origin, steps.join(" ")),
    )?;
    if !state
        .store
        .approve_plan(id, &approval, &auth.username, state.now())?
    {
        return Err(no_longer_waiting());
    }
    state.plan_approved.notify_one();
    let row = load(&state, id)?;
    Ok((StatusCode::ACCEPTED, Json(view(row, state.now())?)))
}

#[utoipa::path(post, path = "/api/assistant/plans/{id}/dismiss", tag = "assistant",
    params(("id" = i64, Path, description = "Plan id")),
    responses((status = 200, body = PlanView), (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Not waiting any more")))]
pub(crate) async fn dismiss_plan(
    State(state): State<AppState>,
    auth: Authed,
    Path(id): Path<i64>,
) -> ApiResult<Json<PlanView>> {
    auth.require(RiskLevel::Low, state.now())?;
    load(&state, id)?;
    if !state.store.dismiss_plan(id, state.now())? {
        return Err(no_longer_waiting());
    }
    state.audit(&auth.username, "plan.dismiss", &id.to_string(), "")?;
    Ok(Json(view(load(&state, id)?, state.now())?))
}
