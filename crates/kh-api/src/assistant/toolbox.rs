//! What the AI may read. Every answer comes from data the panel already
//! shows; none of it holds a secret value, and the scrubber goes over it
//! once more before it leaves.

use kh_ai::provider::BoxFuture;
use kh_ai::{ReadCall, StepRequest, Toolbox};
use serde_json::{Value, json};

use super::{collect, plans};
use crate::{ApiError, ApiResult, AppState, apps, monitoring};

/// Points per series: enough to see a trend.
const POINTS: i64 = 24;

pub(super) struct ServerTools {
    state: AppState,
    daily_tokens: u64,
}

impl ServerTools {
    pub(super) fn new(state: AppState, daily_tokens: u64) -> Self {
        Self {
            state,
            daily_tokens,
        }
    }

    async fn answer(&self, call: ReadCall) -> ApiResult<Value> {
        let s = &self.state;
        Ok(match call {
            ReadCall::ServerOverview => json!(monitoring::snapshot(s)?),
            ReadCall::AppDetails { app } => json!(apps::detail(s, app.as_str())?),
            ReadCall::HostMetrics { hours } => host_series(s, hours)?,
            ReadCall::AppMetrics { app, hours } => {
                let row = apps::load(s, app.as_str())?;
                app_series(s, &row.slug, hours)?
            }
            ReadCall::AppLogs { app, lines } => {
                let row = apps::load(s, app.as_str())?;
                let lines = collect::log_lines(s, &row.slug, lines)
                    .await
                    .map_err(ApiError::Upstream)?;
                json!({"untrusted_log_lines": lines})
            }
            ReadCall::BuildLog { app, deployment } => {
                let id = i64::try_from(deployment).unwrap_or(-1);
                let log = s
                    .store
                    .build_log(app.as_str(), id)?
                    .ok_or(ApiError::NotFound)?;
                let lines: Vec<&str> = log.lines().collect();
                let tail = &lines[lines.len().saturating_sub(200)..];
                json!({"untrusted_log_lines": tail})
            }
        })
    }
}

fn window(state: &AppState, hours: u32) -> (i64, i64) {
    let secs = i64::from(hours) * 3600;
    (state.now() - secs, secs / POINTS)
}

fn host_series(state: &AppState, hours: u32) -> ApiResult<Value> {
    let (since, step) = window(state, hours);
    let points: Vec<Value> = state
        .metrics
        .host_series(since, step)?
        .into_iter()
        .map(|p| {
            json!({"at": p.at, "cpu_pct": p.cpu_pct.round(), "mem_used_mib": p.mem_used >> 20,
                "mem_total_mib": p.mem_total >> 20, "disk_used_mib": p.disk_used >> 20,
                "disk_total_mib": p.disk_total >> 20})
        })
        .collect();
    Ok(json!(points))
}

fn app_series(state: &AppState, app: &str, hours: u32) -> ApiResult<Value> {
    let (since, step) = window(state, hours);
    let points: Vec<Value> = state
        .metrics
        .app_series(app, since, step)?
        .into_iter()
        .map(|p| {
            json!({"at": p.at, "cpu_pct": p.cpu_pct.round(), "mem_mib": p.mem_bytes >> 20,
                "uptime_pct": p.uptime_pct.map(f64::round), "latency_ms": p.latency_ms.map(f64::round)})
        })
        .collect();
    Ok(json!(points))
}

/// For the model: what went wrong, without internal details.
fn plain(e: ApiError) -> String {
    match e {
        ApiError::NotFound => "there is no such app or deployment".into(),
        other => other.to_string(),
    }
}

impl Toolbox for ServerTools {
    fn read<'a>(&'a self, call: ReadCall) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.answer(call).await.map_err(plain) })
    }

    fn check(&self, steps: &[StepRequest]) -> Result<(), String> {
        plans::resolve(&self.state, steps)
            .map(|_| ())
            .map_err(plain)
    }

    fn tokens_left(&self) -> Result<u64, String> {
        let s = &self.state;
        if !s.store.ai_enabled().map_err(|e| plain(e.into()))? {
            return Err("the AI was turned off".into());
        }
        let used = s
            .store
            .ai_tokens_used(s.now())
            .map_err(|e| plain(e.into()))?;
        Ok(self.daily_tokens.saturating_sub(used))
    }

    fn spend(&self, tokens: u64) {
        if let Err(e) = self.state.store.use_ai_tokens(tokens, self.state.now()) {
            tracing::error!(error = %e, "could not count AI tokens");
        }
    }
}
