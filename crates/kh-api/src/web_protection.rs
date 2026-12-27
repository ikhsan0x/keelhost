//! What Caddy does for an app before a request reaches it (ADR-0029).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::{JobKind, RiskLevel};
use kh_protocol::{IpNet, WebProtection};
use kh_store::web_protection::WebProtectionRow;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{load, slug};
use crate::error::ErrorBody;
use crate::jobs::{JobView, enqueue};
use crate::{ApiError, ApiResult, AppState};

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppWebProtection {
    /// Hides files such as `.env` and `.git`, and adds security headers the
    /// app does not send itself.
    pub(crate) enabled: bool,
    /// Addresses or networks that may open the app, at most 32; empty means
    /// everyone.
    pub(crate) allow_from: Vec<String>,
}

impl From<WebProtectionRow> for AppWebProtection {
    fn from(row: WebProtectionRow) -> Self {
        Self {
            enabled: row.enabled,
            allow_from: row.allow_from,
        }
    }
}

fn networks(raw: &[String]) -> ApiResult<Vec<String>> {
    if raw.len() > WebProtection::MAX_FROM {
        let max = WebProtection::MAX_FROM;
        return Err(ApiError::bad(format!("name at most {max} addresses")));
    }
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for one in raw {
        let net = IpNet::parse(one.trim()).map_err(ApiError::bad)?.to_string();
        if !out.contains(&net) {
            out.push(net);
        }
    }
    Ok(out)
}

#[utoipa::path(put, path = "/api/apps/{slug}/web-protection", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = AppWebProtection,
    responses((status = 202, body = JobView, description = "Saved; the job updates the route"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody)))]
pub(crate) async fn put_web_protection(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<AppWebProtection>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let app = slug(&row.slug)?;
    let new = WebProtectionRow {
        enabled: body.enabled,
        allow_from: networks(&body.allow_from)?,
    };
    state
        .store
        .set_web_protection(&row.slug, &new, state.now())?;
    let from = if new.allow_from.is_empty() {
        "everyone".to_owned()
    } else {
        new.allow_from.join(" ")
    };
    let on = if new.enabled { "on" } else { "off" };
    let detail = format!("{on}, open to {from}");
    state.audit(auth.actor(), "app.web_protection", &row.slug, &detail)?;
    let job = enqueue(&state, auth.actor(), &JobKind::ApplyRoute { app })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
