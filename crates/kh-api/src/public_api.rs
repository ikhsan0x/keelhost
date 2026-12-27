//! The small part of the panel that the internet may reach (ADR-0035): a
//! router of its own on a second loopback port, and the setting that opens
//! it under one name.
//!
//! The panel's own router is never behind the public address. What is
//! listed in [`public_router`] is all there is, and Caddy lets only the
//! same requests through.

use std::future::Future;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::{COOKIE, HOST, HeaderValue};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use kh_core::{JobKind, RiskLevel};
use kh_deploy::settings as keys;
use serde::Deserialize;
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use crate::access::bearer;
use crate::apps::{deploy_app, valid_host};
use crate::error::ErrorBody;
use crate::jobs::{JobView, enqueue, get_job};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState, push, security, serve_router};

/// The loopback port Caddy passes the public address to.
pub const PUBLIC_PORT: u16 = kh_protocol::SetPublicApi::PORT;

/// Requests answered at the same time. More are turned away at once, so a
/// flood takes neither the panel's memory nor its database from the owner.
const AT_ONCE: usize = 16;

#[derive(Clone)]
struct Gate {
    state: AppState,
    slots: Arc<Semaphore>,
}

/// What the public address leads to:
///
/// - webhooks of Git hosts, which prove themselves with a signature;
/// - deploying an app, and asking how that went, with an API token.
///
/// Everything else is a 404, and everything is while there is no public
/// address.
pub fn public_router(state: AppState) -> Router {
    let gate = Gate {
        state: state.clone(),
        slots: Arc::new(Semaphore::new(AT_ONCE)),
    };
    let scripts = Router::new()
        .route("/api/apps/{slug}/deploy", post(deploy_app))
        .route("/api/jobs/{id}", get(get_job))
        .route_layer(middleware::from_fn(security::origin_guard))
        .route_layer(middleware::from_fn(need_token));
    Router::new()
        .route("/hooks/{id}", post(push::receive))
        .merge(scripts)
        .method_not_allowed_fallback(security::api_not_found)
        .fallback(security::api_not_found)
        .with_state(state)
        .layer(middleware::from_fn_with_state(gate, admit))
        .layer(middleware::from_fn_with_state(
            HeaderValue::from_static("default-src 'none'"),
            security::headers,
        ))
}

/// Serves [`public_router`] until `shutdown` resolves.
pub async fn serve_public(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_router(listener, public_router(state), shutdown).await
}

/// Whether the request came to the public address.
fn is_addressed(state: &AppState, req: &Request) -> ApiResult<bool> {
    let host = req.headers().get(HOST).and_then(|h| h.to_str().ok());
    let ours = state.store.setting(keys::PUBLIC_API_HOST)?;
    Ok(match (host, ours) {
        (Some(host), Some(ours)) => host.eq_ignore_ascii_case(&ours),
        _ => false,
    })
}

async fn admit(State(gate): State<Gate>, mut req: Request, next: Next) -> Response {
    let Ok(_slot) = gate.slots.try_acquire() else {
        return ApiError::Busy.into_response();
    };
    match is_addressed(&gate.state, &req) {
        Ok(true) => {}
        Ok(false) => return ApiError::NotFound.into_response(),
        Err(e) => return e.into_response(),
    }
    // A session of the panel is worth nothing here, even a stolen one.
    req.headers_mut().remove(COOKIE);
    next.run(req).await
}

/// The handlers behind this also take a session, in the panel.
async fn need_token(req: Request, next: Next) -> Response {
    if bearer(req.headers()).is_none() {
        return ApiError::BadToken.into_response();
    }
    next.run(req).await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicApiBody {
    /// A name of its own, such as `hooks.example.com`. No app may have it.
    pub(crate) host: String,
}

/// Opens the public address, or moves it. Webhooks have the new address
/// right away; the Git hosts have to be told.
#[utoipa::path(put, path = "/api/settings/public-api", tag = "settings", request_body = PublicApiBody,
    responses((status = 202, body = JobView, description = "Saved; the job sets DNS and the route"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody, description = "An app has this name, or the port behind it is taken")))]
pub(crate) async fn put_public_api(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<PublicApiBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let host = valid_host(&req.host)?;
    if let Some(app) = state.store.domain_owner(&host)? {
        return Err(ApiError::Conflict(format!(
            "{host} belongs to the app {app}; choose a name of its own"
        )));
    }
    if !state.config.public_api {
        return Err(ApiError::Conflict(format!(
            "another program on this server uses port {PUBLIC_PORT}; stop it, restart the panel and \
             try again"
        )));
    }
    state.store.set_setting(keys::PUBLIC_API_HOST, &host)?;
    state.audit(&auth.username, "settings.public_api.set", "", &host)?;
    state.tell_owner(format!(
        "The internet can now reach webhooks and deploys with an API token at {host}."
    ));
    let job = enqueue(&state, &auth.username, &JobKind::ApplyPublicApi)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Closes the public address. It only takes access away, so it needs no
/// fresh second factor. Webhooks stay, and work again under a new address.
#[utoipa::path(delete, path = "/api/settings/public-api", tag = "settings",
    responses((status = 202, body = JobView, description = "The panel answers nothing there from now on; the job removes the route"),
        (status = 404, body = ErrorBody, description = "It was not open")))]
pub(crate) async fn delete_public_api(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    let host = state.store.setting(keys::PUBLIC_API_HOST)?;
    let host = host.ok_or(ApiError::NotFound)?;
    state.store.delete_setting(keys::PUBLIC_API_HOST)?;
    state.audit(&auth.username, "settings.public_api.delete", "", &host)?;
    let job = enqueue(&state, &auth.username, &JobKind::ApplyPublicApi)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
