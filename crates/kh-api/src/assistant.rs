//! The assistant (ADR-0025): checks without the AI, questions to it, and
//! the plans that come out of both.
//!
//! A run goes on in the background and the UI asks for its result. The
//! runbooks always run first; the LLM is only called for a question.

mod collect;
mod plans;
mod proposals;
mod provider;
mod toolbox;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_ai::{Answer, AskError, Budget, Question, Report};
use kh_core::{AppSlug, RiskLevel};
use kh_store::assistant::{Origin, RunResult, RunRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub(crate) use self::collect::scrubber;
use self::plans::PlanView;
pub(crate) use self::proposals::{plan_of_token, propose_over_mcp};
use self::provider::{ProviderSettings, ProviderView};
use self::toolbox::ServerTools;
use crate::apps::load;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

const MAX_QUESTION: usize = 2000;
const LISTED_RUNS: u32 = 20;

pub(crate) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_assistant))
        .routes(routes!(provider::put_enabled))
        .routes(routes!(provider::put_provider, provider::delete_provider))
        .routes(routes!(provider::test_provider))
        .routes(routes!(list_assistant_runs, start_assistant_run))
        .routes(routes!(get_assistant_run))
        .routes(routes!(plans::approve_plan))
        .routes(routes!(plans::dismiss_plan))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AssistantView {
    /// False after `keel ai off` or the switch here. Checks still work.
    pub(crate) enabled: bool,
    /// Absent until the owner has set one up.
    pub(crate) provider: Option<ProviderView>,
    /// Since 00:00 UTC.
    pub(crate) tokens_today: u64,
}

#[utoipa::path(get, path = "/api/assistant", tag = "assistant",
    responses((status = 200, body = AssistantView), (status = 401, body = ErrorBody)))]
pub(crate) async fn get_assistant(
    State(state): State<AppState>,
    _auth: Authed,
) -> ApiResult<Json<AssistantView>> {
    Ok(Json(view(&state)?))
}

fn view(state: &AppState) -> ApiResult<AssistantView> {
    Ok(AssistantView {
        enabled: state.store.ai_enabled()?,
        provider: provider::load(state)?.map(ProviderView::from),
        tokens_today: state.store.ai_tokens_used(state.now())?,
    })
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRun {
    /// A question for the AI, at most 2000 characters. Without one, only
    /// Keelhost's own checks run and nothing leaves the server.
    #[serde(default)]
    pub(crate) question: Option<String>,
    /// Look at this app only.
    #[serde(default)]
    pub(crate) app: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FindingView {
    /// Name of the runbook, e.g. `out_of_memory`.
    pub(crate) runbook: String,
    /// critical, warning or info.
    pub(crate) severity: &'static str,
    pub(crate) app: Option<String>,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) advice: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AssistantRunView {
    pub(crate) id: i64,
    /// Absent for a check without the AI.
    pub(crate) question: Option<String>,
    pub(crate) app: Option<String>,
    /// running, done or failed.
    pub(crate) state: String,
    /// What Keelhost's own checks found, most severe first.
    pub(crate) findings: Vec<FindingView>,
    /// Open alerts the checks have no explanation for.
    pub(crate) unexplained: Vec<String>,
    /// Plain text written by the AI. Never render it as HTML or Markdown.
    pub(crate) answer: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) plans: Vec<PlanView>,
    /// Name of the API token whose AI proposed this plan over MCP. Absent
    /// for what was asked here in the panel.
    pub(crate) proposed_by: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) finished_at: Option<i64>,
}

fn run_view(state: &AppState, row: RunRow) -> ApiResult<AssistantRunView> {
    let report: Report = row
        .report_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| ApiError::Internal(format!("stored report {}: {e}", row.id)))?
        .unwrap_or_default();
    let plans = state
        .store
        .plans_of_run(row.id)?
        .into_iter()
        .map(|p| plans::view(p, state.now()))
        .collect::<ApiResult<_>>()?;
    let findings = report
        .findings
        .into_iter()
        .map(|f| FindingView {
            runbook: f.runbook,
            severity: f.severity.as_str(),
            app: f.app.map(String::from),
            title: f.title,
            detail: f.detail,
            advice: f.advice,
        })
        .collect();
    Ok(AssistantRunView {
        id: row.id,
        question: row.question,
        app: row.app_slug,
        state: row.state,
        findings,
        unexplained: report.unexplained,
        answer: row.answer,
        error: row.error,
        model: row.model,
        plans,
        proposed_by: row.token.map(|(_, name)| name),
        created_at: row.created_at,
        finished_at: row.finished_at,
    })
}

#[utoipa::path(get, path = "/api/assistant/runs", tag = "assistant",
    responses((status = 200, body = Vec<AssistantRunView>, description = "The last 20, newest first")))]
pub(crate) async fn list_assistant_runs(
    State(state): State<AppState>,
    _auth: Authed,
) -> ApiResult<Json<Vec<AssistantRunView>>> {
    let rows = state.store.assistant_runs(LISTED_RUNS)?;
    rows.into_iter()
        .map(|r| run_view(&state, r))
        .collect::<ApiResult<_>>()
        .map(Json)
}

#[utoipa::path(get, path = "/api/assistant/runs/{id}", tag = "assistant",
    params(("id" = i64, Path, description = "Run id")),
    responses((status = 200, body = AssistantRunView), (status = 404, body = ErrorBody)))]
pub(crate) async fn get_assistant_run(
    State(state): State<AppState>,
    _auth: Authed,
    Path(id): Path<i64>,
) -> ApiResult<Json<AssistantRunView>> {
    let row = state.store.assistant_run(id)?.ok_or(ApiError::NotFound)?;
    Ok(Json(run_view(&state, row)?))
}

#[utoipa::path(post, path = "/api/assistant/runs", tag = "assistant", request_body = StartRun,
    responses((status = 202, body = AssistantRunView, description = "Started; ask for its result"),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody, description = "No such app"),
        (status = 409, body = ErrorBody, description = "Another run is under way, or the AI is off or not set up")))]
pub(crate) async fn start_assistant_run(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<StartRun>,
) -> ApiResult<(StatusCode, Json<AssistantRunView>)> {
    auth.require(RiskLevel::Low, state.now())?;
    let question = req
        .question
        .map(|q| q.trim().to_owned())
        .filter(|q| !q.is_empty());
    if question
        .as_ref()
        .is_some_and(|q| q.chars().count() > MAX_QUESTION)
    {
        return Err(ApiError::bad(format!(
            "a question can have at most {MAX_QUESTION} characters"
        )));
    }
    let app = req.app.map(|a| load(&state, &a)).transpose()?;
    let app = app.map(|a| crate::apps::slug(&a.slug)).transpose()?;
    let ai = match &question {
        Some(_) => Some(provider::ready(&state)?),
        None => None,
    };
    let target = app.as_ref().map(AppSlug::as_str);
    let id = state
        .store
        .start_assistant_run(question.as_deref(), target, state.now())?
        .ok_or_else(|| {
            ApiError::Conflict("the assistant is still busy with the last one".into())
        })?;
    let action = if ai.is_some() {
        "assistant.ask"
    } else {
        "assistant.check"
    };
    let model = ai.as_ref().map(|p| p.model.as_str()).unwrap_or_default();
    state.audit(&auth.username, action, target.unwrap_or("host"), model)?;
    let row = state.store.assistant_run(id)?.ok_or(ApiError::NotFound)?;
    let started = run_view(&state, row)?;
    tokio::spawn(carry_out(state, id, app, question.zip(ai)));
    Ok((StatusCode::ACCEPTED, Json(started)))
}

/// Does the work of a run and records what came of it.
async fn carry_out(
    state: AppState,
    id: i64,
    app: Option<AppSlug>,
    ask: Option<(String, ProviderSettings)>,
) {
    let model = ask.as_ref().map(|(_, p)| p.model.clone());
    let (report, answer) = match check(&state, id, app.clone()).await {
        Err(e) => (None, Err(internal(&e))),
        Ok(report) => {
            let answer = match ask {
                None => Ok(None),
                Some((q, p)) => answer(&state, id, app.as_ref(), &q, &report, &p)
                    .await
                    .map(Some),
            };
            (serde_json::to_string(&report).ok(), answer)
        }
    };
    let result = RunResult {
        report_json: report.as_deref(),
        answer: answer.as_ref().ok().and_then(Option::as_deref),
        error: answer.as_ref().err().map(String::as_str),
        model: model.as_deref(),
    };
    if let Err(e) = state.store.finish_assistant_run(id, &result, state.now()) {
        tracing::error!(run = id, error = %e, "could not record an assistant run");
    }
}

fn internal(e: &ApiError) -> String {
    if let ApiError::Internal(detail) = e {
        tracing::error!(%detail, "assistant run failed");
    }
    e.to_string()
}

/// Runs the runbooks and stores the plans they propose.
async fn check(state: &AppState, run: i64, app: Option<AppSlug>) -> ApiResult<Report> {
    let snapshot = collect::snapshot(state, app).await?;
    let report = kh_ai::examine(&snapshot);
    for (i, f) in report.findings.iter().enumerate() {
        if f.steps.is_empty() {
            continue;
        }
        let finding = u32::try_from(i).ok();
        // Its advice still stands when the steps do not fit the server.
        if let Err(e) = plans::propose(state, run, Origin::Runbook, finding, &f.title, &f.steps) {
            tracing::warn!(runbook = %f.runbook, error = %e, "no plan for this finding");
        }
    }
    Ok(report)
}

/// Asks the AI. The error is for the owner.
async fn answer(
    state: &AppState,
    run: i64,
    app: Option<&AppSlug>,
    text: &str,
    report: &Report,
    settings: &ProviderSettings,
) -> Result<String, String> {
    let model = provider::connect(state, settings)
        .await
        .map_err(|e| internal(&e))?;
    let scrubber = scrubber(state).map_err(|e| internal(&e))?;
    let tools = ServerTools::new(state.clone(), settings.daily_tokens);
    let question = Question {
        text,
        app: app.map(AppSlug::as_str),
        now: state.now(),
        report,
        share_logs: settings.share_logs,
    };
    let Answer { mut text, proposal } =
        kh_ai::ask(&model, &tools, &scrubber, &question, Budget::default())
            .await
            .map_err(|e: AskError| e.to_string())?;
    if let Some(p) = proposal {
        // The steps fitted a moment ago; the answer counts without them too.
        if let Err(e) = plans::propose(state, run, Origin::Ai, None, &p.summary, &p.steps) {
            let why = internal(&e);
            text.push_str(&format!(
                "\n\n[Keelhost: the AI's plan does not fit the server any more: {why}]"
            ));
        }
    }
    Ok(text)
}
