//! The MCP endpoint (ADR-0036): an AI such as Claude uses the panel's API
//! through typed tools, with an API token of the owner.
//!
//! A tool never does anything itself. Its request goes through the same
//! router as one from a script, with the same token, so rights, rate limits
//! and the audit log are those of the API. What this module adds: `keel ai
//! off` stops it, secrets the panel knows are removed from every answer,
//! and the audit log says that it was an AI.

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use axum::{Json, Router};
use kh_mcp::protocol::{METHOD_HEADER, NAME_HEADER, VERSION_HEADER};
use kh_mcp::tools::Shape;
use kh_mcp::{Headers, Incoming, Reply, TOOLS, Tool, Work, output};
use kh_policy::token::{Target, TokenDenied, TokenGrant, TokenRight};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::access::{OverMcp, Reach, TokenAuth, authenticate, bearer, opening};
use crate::assistant::{plan_of_token, propose_over_mcp, scrubber};
use crate::{ApiError, ApiResult, AppState};

pub(crate) const PATH: &str = "/api/mcp";

/// A call is a few names and numbers.
const MAX_BODY: usize = 64 * 1024;
/// More than any endpoint behind a tool answers.
const MAX_ANSWER: usize = 8 * 1024 * 1024;

const OFF: &str = "The owner turned the AI features of this server off, so nothing was read or changed. Only the owner can turn them on again: in the panel under Settings, or on the server with `keel ai on`.";

/// `api` is the panel's own API with its state.
pub(crate) fn endpoint(api: Router) -> MethodRouter<AppState> {
    post(
        move |State(state): State<AppState>, headers: HeaderMap, body: Bytes| async move {
            let mut answer = match answer(&state, api, &headers, &body).await {
                Ok(Some(reply)) => write(reply),
                Ok(None) => StatusCode::ACCEPTED.into_response(),
                Err(e) => e.into_response(),
            };
            if answer.status() == StatusCode::UNAUTHORIZED {
                let scheme = HeaderValue::from_static("Bearer");
                answer.headers_mut().insert(WWW_AUTHENTICATE, scheme);
            }
            answer
        },
    )
    .layer(DefaultBodyLimit::max(MAX_BODY))
}

fn write(reply: Reply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::OK);
    (status, Json(reply.body)).into_response()
}

async fn answer(
    state: &AppState,
    api: Router,
    headers: &HeaderMap,
    body: &[u8],
) -> ApiResult<Option<Reply>> {
    let presented = bearer(headers).ok_or(ApiError::BadToken)?;
    // As a read: a change is counted when its own request comes through.
    let token = authenticate(state, presented, false)?;
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let mcp = Headers {
        version: header(VERSION_HEADER),
        method: header(METHOD_HEADER),
        name: header(NAME_HEADER),
    };
    Ok(Some(match kh_mcp::read(body, &mcp) {
        Incoming::Notification => return Ok(None),
        Incoming::Done(reply) => reply,
        Incoming::ListTools(open) => {
            let allowed = TOOLS.iter().filter(|t| may_use(&token.grant, t).is_ok());
            open.tools(allowed.map(Tool::definition).collect())
        }
        Incoming::CallTool {
            open,
            name,
            arguments,
        } => match kh_mcp::find(&name) {
            None => open.unknown_tool(),
            Some(tool) => match call(state, api, headers, &token, tool, &arguments).await? {
                Ok(text) => open.text(&text, false),
                Err(text) => open.text(&text, true),
            },
        },
    }))
}

/// The right a tool needs, and what for. Plans change nothing by
/// themselves; seeing the apps is enough to propose one.
fn needs(tool: &Tool) -> Result<(Option<TokenRight>, Reach), TokenDenied> {
    match tool.endpoint() {
        None => Ok((Some(TokenRight::Read), Reach::Listed)),
        Some((method, path)) => opening(method, path)
            .map(|o| (o.right, o.reach))
            .ok_or(TokenDenied::NotForTokens),
    }
}

/// Whether the token can use a tool on any app at all. The app itself is
/// checked by the API.
fn may_use(grant: &TokenGrant, tool: &Tool) -> Result<(), TokenDenied> {
    let (right, reach) = needs(tool)?;
    let target = match reach {
        Reach::Server => Target::Server,
        Reach::App | Reach::Listed => Target::Listed,
    };
    grant.check(right, target)
}

/// Carries out a call. The inner result is the text for the model, `Err` if
/// it did not work; the outer error is a fault of the panel.
async fn call(
    state: &AppState,
    api: Router,
    headers: &HeaderMap,
    token: &TokenAuth,
    tool: &Tool,
    arguments: &Value,
) -> ApiResult<Result<String, String>> {
    // Before anything else is looked at.
    if !state.store.ai_enabled()? {
        return Ok(Err(OFF.into()));
    }
    let scrubber = scrubber(state)?;
    let clean = |text: &str| scrubber.text(text);
    let done = match may_use(&token.grant, tool) {
        Err(denied) => Err(denied.to_string()),
        Ok(()) => match tool.call(arguments) {
            Err(wrong) => Err(wrong),
            Ok(call) => match call.work {
                Work::Ask(request) => {
                    if tool.shape == Shape::Log {
                        // Reading is not recorded for scripts, but log lines
                        // leave the server for the provider of an AI.
                        let app = call.app.as_ref().map_or("", |a| a.as_str());
                        state.audit(&token.mcp_actor(), "mcp.read_log", app, tool.name)?;
                    }
                    ask(api, headers, &request).await?
                }
                Work::Propose { summary, steps } => {
                    // The owner reads it, and it is stored.
                    let summary = clean(&summary);
                    for_the_model(propose_over_mcp(state, token, &summary, &steps))?
                }
                Work::Plan(id) => for_the_model(plan_of_token(state, token, id))?,
            },
        },
    };
    Ok(match done {
        Ok(value) => Ok(output::write(tool.shape, value, &clean)),
        Err(message) => Err(output::write_error(&message, &clean)),
    })
}

/// Tells the model what it can act on; a fault of the panel stays one.
fn for_the_model(result: ApiResult<Value>) -> ApiResult<Result<Value, String>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(e @ ApiError::Internal(_)) => Err(e),
        Err(e) => Ok(Err(e.to_string())),
    }
}

/// Sends a request through the panel's API as the caller.
async fn ask(
    api: Router,
    headers: &HeaderMap,
    request: &kh_mcp::tools::Request,
) -> ApiResult<Result<Value, String>> {
    let internal = |e: String| ApiError::Internal(format!("{}: {e}", request.uri));
    let mut inner = Request::builder()
        .method(request.method)
        .uri(&request.uri)
        .extension(OverMcp)
        .body(Body::empty())
        .map_err(|e| internal(e.to_string()))?;
    if let Some(token) = headers.get(AUTHORIZATION) {
        inner.headers_mut().insert(AUTHORIZATION, token.clone());
    }
    let answer = match api.oneshot(inner).await {
        Ok(answer) => answer,
        Err(never) => match never {},
    };
    let status = answer.status();
    let body = to_bytes(answer.into_body(), MAX_ANSWER)
        .await
        .map_err(|e| internal(e.to_string()))?;
    let value: Value = match body.is_empty() {
        true => json!({}),
        false => serde_json::from_slice(&body).map_err(|e| internal(e.to_string()))?,
    };
    if status.is_success() {
        return Ok(Ok(value));
    }
    if status == StatusCode::NOT_FOUND {
        return Ok(Err(
            "there is nothing with that name or id; look it up with the tool that lists it".into(),
        ));
    }
    let message = value["message"].as_str().unwrap_or("it did not work");
    Ok(Err(message.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool can only stand for an endpoint that is open to tokens, and
    /// never for one that decides what code runs or touches stored data.
    #[test]
    fn tools_need_no_more_than_four_rights() {
        for tool in TOOLS {
            let (right, _) = needs(tool).unwrap_or_else(|e| panic!("{}: {e}", tool.name));
            assert!(
                !matches!(right, Some(TokenRight::Configure | TokenRight::Data)),
                "{} needs {right:?}",
                tool.name
            );
            assert_eq!(
                tool.shape == Shape::Log,
                right == Some(TokenRight::Logs),
                "{}",
                tool.name
            );
        }
    }
}
