//! Dashboard data: host and app metrics, alerts, the audit log, and the
//! alert webhook setting. Everything here is read-only except the webhook.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use kh_core::RiskLevel;
use kh_deploy::notify::{parse_webhook_url, resolve_public};
use kh_deploy::{WEBHOOK_NAME, WEBHOOK_SCOPE, WebhookNotifier};
use kh_metrics::{AlertKind, Signal};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::access::Caller;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// Points per chart: enough for a smooth line, little enough for a phone.
const POINTS: i64 = 120;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub(crate) enum Range {
    #[default]
    #[serde(rename = "1h")]
    H1,
    #[serde(rename = "6h")]
    H6,
    #[serde(rename = "24h")]
    H24,
    #[serde(rename = "7d")]
    D7,
}

impl Range {
    fn secs(self) -> i64 {
        match self {
            Range::H1 => 3600,
            Range::H6 => 6 * 3600,
            Range::H24 => 24 * 3600,
            Range::D7 => 7 * 24 * 3600,
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RangeQuery {
    /// `1h` (default), `6h`, `24h` or `7d`.
    #[param(value_type = Option<String>)]
    range: Option<Range>,
}

impl RangeQuery {
    /// (since, bucket seconds)
    fn window(&self, now: i64) -> (i64, i64) {
        let secs = self.range.unwrap_or_default().secs();
        (now - secs, (secs / POINTS).max(5))
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HostNow {
    pub at: i64,
    pub cpu_pct: f64,
    pub load1: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub disk_used: u64,
    pub disk_total: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AppHealth {
    pub slug: String,
    /// The owner stopped the app, so it is not checked.
    pub stopped: bool,
    /// Container state from the last sample, if a container exists.
    pub state: Option<String>,
    pub cpu_pct: Option<f64>,
    pub mem_bytes: Option<u64>,
    pub mem_limit_bytes: Option<u64>,
    pub restart_count: Option<u32>,
    /// Result of the last uptime probe, if the app has a live deployment.
    pub up: Option<bool>,
    pub status: Option<u16>,
    pub latency_ms: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Overview {
    pub host: Option<HostNow>,
    pub apps: Vec<AppHealth>,
    pub open_alerts: Vec<AlertView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HostPointView {
    pub at: i64,
    pub cpu_pct: f64,
    pub load1: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AppPointView {
    pub at: i64,
    pub cpu_pct: f64,
    pub mem_bytes: u64,
    pub uptime_pct: Option<f64>,
    /// Mean probe duration for HTTP responses, excluding connection failures and timeouts.
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AlertView {
    pub id: i64,
    pub kind: String,
    /// The app, or `host`.
    pub subject: String,
    pub message: String,
    pub opened_at: i64,
    pub resolved_at: Option<i64>,
}

impl From<kh_store::alerts::AlertRow> for AlertView {
    fn from(r: kh_store::alerts::AlertRow) -> Self {
        Self {
            id: r.id,
            kind: r.kind,
            subject: r.subject,
            message: r.message,
            opened_at: r.opened_at,
            resolved_at: r.resolved_at,
        }
    }
}

#[utoipa::path(get, path = "/api/overview", tag = "monitoring",
    responses((status = 200, body = Overview), (status = 401, body = ErrorBody)))]
pub(crate) async fn overview(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<Json<Overview>> {
    let mut all = snapshot(&state)?;
    if auth.only_apps().is_some() {
        all.host = None;
        all.apps.retain(|a| auth.sees(Some(&a.slug)));
        all.open_alerts.retain(|a| auth.sees(Some(&a.subject)));
    }
    Ok(Json(all))
}

/// The latest samples and open alerts.
pub(crate) fn snapshot(state: &AppState) -> ApiResult<Overview> {
    let host = state.metrics.latest_host()?.map(|h| HostNow {
        at: h.at,
        cpu_pct: h.cpu_pct,
        load1: h.load1,
        mem_used: h.mem_used,
        mem_total: h.mem_total,
        swap_used: h.swap_used,
        disk_used: h.disk_used,
        disk_total: h.disk_total,
    });
    let containers: HashMap<String, kh_metrics::ContainerSample> = state
        .metrics
        .latest_containers()?
        .map(|(_, v)| v.into_iter().map(|c| (c.app.clone(), c)).collect())
        .unwrap_or_default();
    let probes: HashMap<String, kh_metrics::ProbeResult> = state
        .metrics
        .latest_probes()?
        .map(|(_, v)| v.into_iter().map(|p| (p.app.clone(), p)).collect())
        .unwrap_or_default();
    let apps = state
        .store
        .app_slugs()?
        .into_iter()
        .map(|slug| -> ApiResult<AppHealth> {
            let stopped = state.store.app(&slug)?.is_some_and(|a| a.stopped);
            let c = containers.get(&slug);
            // The last check of a stopped app is from before it stopped.
            let p = probes.get(&slug).filter(|_| !stopped);
            Ok(AppHealth {
                stopped,
                state: c.map(|c| c.state.clone()),
                cpu_pct: c.map(|c| c.cpu_pct),
                mem_bytes: c.map(|c| c.mem_bytes),
                mem_limit_bytes: c.map(|c| c.mem_limit_bytes),
                restart_count: c.map(|c| c.restart_count),
                up: p.map(|p| p.ok),
                status: p.and_then(|p| p.status),
                latency_ms: p.map(|p| p.latency_ms),
                slug,
            })
        })
        .collect::<ApiResult<_>>()?;
    let open_alerts = state
        .store
        .alerts(true, 100)?
        .into_iter()
        .map(AlertView::from)
        .collect();
    Ok(Overview {
        host,
        apps,
        open_alerts,
    })
}

#[utoipa::path(get, path = "/api/metrics/host", tag = "monitoring", params(RangeQuery),
    responses((status = 200, body = Vec<HostPointView>), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody)))]
pub(crate) async fn host_metrics(
    State(state): State<AppState>,
    _auth: Caller,
    Query(q): Query<RangeQuery>,
) -> ApiResult<Json<Vec<HostPointView>>> {
    let (since, step) = q.window(state.now());
    let points = state
        .metrics
        .host_series(since, step)?
        .into_iter()
        .map(|p| HostPointView {
            at: p.at,
            cpu_pct: p.cpu_pct,
            load1: p.load1,
            mem_used: p.mem_used,
            mem_total: p.mem_total,
            disk_used: p.disk_used,
            disk_total: p.disk_total,
            net_rx_bps: p.net_rx_bps,
            net_tx_bps: p.net_tx_bps,
        })
        .collect();
    Ok(Json(points))
}

#[utoipa::path(get, path = "/api/metrics/apps/{slug}", tag = "monitoring", params(("slug" = String, Path), RangeQuery),
    responses((status = 200, body = Vec<AppPointView>), (status = 404, body = ErrorBody)))]
pub(crate) async fn app_metrics(
    State(state): State<AppState>,
    _auth: Caller,
    Path(raw): Path<String>,
    Query(q): Query<RangeQuery>,
) -> ApiResult<Json<Vec<AppPointView>>> {
    let slug = crate::apps::slug(&raw)?;
    state.store.app(slug.as_str())?.ok_or(ApiError::NotFound)?;
    let (since, step) = q.window(state.now());
    let points = state
        .metrics
        .app_series(slug.as_str(), since, step)?
        .into_iter()
        .map(|p| AppPointView {
            at: p.at,
            cpu_pct: p.cpu_pct,
            mem_bytes: p.mem_bytes,
            uptime_pct: p.uptime_pct,
            latency_ms: p.latency_ms,
        })
        .collect();
    Ok(Json(points))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AlertsQuery {
    /// Only open alerts.
    open: Option<bool>,
    /// At most this many (default 50, max 200).
    limit: Option<u32>,
}

#[utoipa::path(get, path = "/api/alerts", tag = "monitoring", params(AlertsQuery),
    responses((status = 200, body = Vec<AlertView>), (status = 401, body = ErrorBody)))]
pub(crate) async fn list_alerts(
    State(state): State<AppState>,
    auth: Caller,
    Query(q): Query<AlertsQuery>,
) -> ApiResult<Json<Vec<AlertView>>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    // Alerts of other apps must not use up the limit.
    let read = match auth.only_apps() {
        None => limit,
        Some(_) => u32::MAX,
    };
    let rows = state.store.alerts(q.open.unwrap_or(false), read)?;
    let seen = rows.into_iter().filter(|a| auth.sees(Some(&a.subject)));
    Ok(Json(
        seen.take(limit as usize).map(AlertView::from).collect(),
    ))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AuditEventView {
    pub seq: i64,
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AuditPage {
    pub events: Vec<AuditEventView>,
    /// Pass as `before` for the next (older) page; absent on the last page.
    pub next_before: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AuditQuery {
    /// Only events older than this sequence number.
    before: Option<i64>,
    /// Only actions starting with this, for example `app.` or `auth.`.
    action: Option<String>,
    /// Page size (default 50, max 200).
    limit: Option<u32>,
}

#[utoipa::path(get, path = "/api/audit", tag = "monitoring", params(AuditQuery),
    responses((status = 200, body = AuditPage), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody)))]
pub(crate) async fn audit_log(
    State(state): State<AppState>,
    _auth: Authed,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<AuditPage>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let action = q.action.as_deref().map(str::trim).filter(|a| !a.is_empty());
    if action.is_some_and(|a| {
        a.len() > 64
            || !a
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    }) {
        return Err(ApiError::bad(
            "action filter may only contain letters, digits, dots and underscores",
        ));
    }
    let events: Vec<AuditEventView> = state
        .store
        .audit_page(q.before, action, limit)?
        .into_iter()
        .map(|e| AuditEventView {
            seq: e.seq,
            at: e.at,
            actor: e.actor,
            action: e.action,
            target: e.target,
            detail: e.detail,
        })
        .collect();
    let full = events.len() == limit as usize;
    let next_before = events.last().filter(|_| full).map(|e| e.seq);
    Ok(Json(AuditPage {
        events,
        next_before,
    }))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AuditVerification {
    /// True when every event's hash matches the chain.
    pub intact: bool,
    /// The first event whose hash does not match, if any.
    pub broken_at: Option<i64>,
}

#[utoipa::path(get, path = "/api/audit/verify", tag = "monitoring",
    responses((status = 200, body = AuditVerification), (status = 401, body = ErrorBody)))]
pub(crate) async fn verify_audit(
    State(state): State<AppState>,
    _auth: Authed,
) -> ApiResult<Json<AuditVerification>> {
    match state.store.verify_audit_chain() {
        Ok(()) => Ok(Json(AuditVerification {
            intact: true,
            broken_at: None,
        })),
        Err(kh_store::StoreError::AuditChainBroken(seq)) => Ok(Json(AuditVerification {
            intact: false,
            broken_at: Some(seq),
        })),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AlertWebhook {
    /// An `https://` URL that accepts a JSON POST (Slack and Discord
    /// incoming webhooks work as is).
    pub(crate) url: String,
}

#[utoipa::path(put, path = "/api/settings/alerts/webhook", tag = "settings", request_body = AlertWebhook,
    responses((status = 204, description = "Stored encrypted"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn put_webhook(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<AlertWebhook>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    let url = parse_webhook_url(&req.url).map_err(|e| ApiError::bad(e.to_string()))?;
    let host = url.host_str().unwrap_or_default().to_owned();
    let port = url.port_or_known_default().unwrap_or(443);
    resolve_public(&host, port)
        .await
        .map_err(|e| ApiError::bad(e.to_string()))?;
    let sealed = state
        .key
        .seal(WEBHOOK_SCOPE, WEBHOOK_NAME, url.as_str().as_bytes())?;
    state
        .store
        .put_secret(WEBHOOK_SCOPE, WEBHOOK_NAME, &sealed, state.now())?;
    // The URL may carry a token; only the host goes in the audit log.
    state.audit(&auth.username, "settings.alerts_webhook.set", &host, "")?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/settings/alerts/webhook", tag = "settings",
    responses((status = 204), (status = 403, body = ErrorBody)))]
pub(crate) async fn delete_webhook(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    state.store.delete_secret(WEBHOOK_SCOPE, WEBHOOK_NAME)?;
    state.audit(&auth.username, "settings.alerts_webhook.delete", "", "")?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/settings/alerts/webhook/test", tag = "settings",
    responses((status = 204, description = "Test message delivered"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(crate) async fn test_webhook(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let notifier = WebhookNotifier {
        store: state.store.clone(),
        key: state.key.clone(),
    };
    let signal = Signal {
        key: "test".into(),
        kind: AlertKind::AppDown,
        subject: "host".into(),
        firing: true,
        message: "Test message from Keelhost; alerts will look like this.".into(),
    };
    match notifier.send(&signal, state.now()).await {
        Ok(true) => {
            state.audit(&auth.username, "settings.alerts_webhook.test", "", "")?;
            Ok(StatusCode::NO_CONTENT)
        }
        Ok(false) => Err(ApiError::bad("no alert webhook is set")),
        Err(e) => Err(ApiError::Upstream(e.to_string())),
    }
}
