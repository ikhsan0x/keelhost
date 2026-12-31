//! Plans that an AI outside the panel proposes over MCP (ADR-0036). They
//! wait on the Assistant page like those of the panel's own AI, and only the
//! owner can approve them there.

use kh_ai::StepRequest;
use kh_store::assistant::Origin;
use serde_json::{Value, json};

use super::plans::{self, GOOD_FOR_SECS};
use crate::access::TokenAuth;
use crate::{ApiError, ApiResult, AppState};

/// Plans of tokens that may wait for the owner at once.
const MAX_WAITING: u32 = 5;

/// Checks a plan and puts it in front of the owner. Every error is for the
/// model.
pub(crate) fn propose_over_mcp(
    state: &AppState,
    token: &TokenAuth,
    summary: &str,
    steps: &[StepRequest],
) -> ApiResult<Value> {
    // The same words as for an app that does not exist.
    if let Some(step) = steps.iter().find(|s| !token.grant.covers(s.app().as_str())) {
        return Err(plans::no_such_app(step.app().as_str()));
    }
    plans::resolve(state, steps)?;
    let first = steps.first().map(|s| s.app().as_str());
    let app = first.filter(|a| steps.iter().all(|s| s.app().as_str() == *a));
    let now = state.now();
    let run = state
        .store
        .add_mcp_run(
            (&token.row.public_id, &token.row.name),
            app,
            (MAX_WAITING, now - GOOD_FOR_SECS),
            now,
        )?
        .ok_or_else(|| {
            ApiError::Conflict(format!(
                "{MAX_WAITING} proposed plans wait for the owner already; ask the user to answer them in the panel first"
            ))
        })?;
    let id = plans::propose(state, run, Origin::Ai, None, summary, steps)?;
    let detail = describe(state, id)?;
    state.audit(
        &token.mcp_actor(),
        "plan.propose",
        &id.to_string(),
        &detail["steps"].to_string(),
    )?;
    Ok(detail)
}

/// A plan that this token proposed, and no other.
pub(crate) fn plan_of_token(state: &AppState, token: &TokenAuth, id: i64) -> ApiResult<Value> {
    let run = match state.store.plan(id)? {
        Some(plan) => state.store.assistant_run(plan.run_id)?,
        None => None,
    };
    run.and_then(|r| r.token)
        .filter(|(of, _)| *of == token.row.public_id)
        .ok_or_else(|| ApiError::bad("this connection has proposed no such plan"))?;
    describe(state, id)
}

fn describe(state: &AppState, id: i64) -> ApiResult<Value> {
    let row = state.store.plan(id)?.ok_or(ApiError::NotFound)?;
    let plan = plans::view(row, state.now())?;
    let next = match plan.state.as_str() {
        "proposed" => {
            "Nothing has run. Ask the user to look at it in the Keelhost panel under Assistant and to approve or dismiss it there within an hour."
        }
        "running" => "The owner approved it and its steps run one after the other.",
        "succeeded" => "The owner approved it and every step is done.",
        "failed" => "A step failed or the plan was stopped; the steps after it did not run.",
        "dismissed" => "The owner did not want it. Do not propose the same again.",
        _ => "Nobody answered within an hour, so it can no longer be approved.",
    };
    Ok(json!({
        "plan": plan.id,
        "state": plan.state,
        "steps": plan.steps,
        "steps_done": plan.steps_done,
        "error": plan.error,
        "next": next,
    }))
}
