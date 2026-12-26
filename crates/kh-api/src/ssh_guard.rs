//! Addresses that are blocked after failed SSH logins (ADR-0028). The
//! helper alone decides who gets on that list; from here a block can only
//! be lifted.

use axum::Json;
use axum::extract::State;
use kh_core::RiskLevel;
use kh_deploy::SshGuardOp;
use kh_protocol::{IpNet, ReleaseSsh, SetSshGuard, SshGuardState};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::ErrorBody;
use crate::firewall::{access, refused};
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SshBlocked {
    /// An IPv4 address, or an IPv6 network of the size one server gets.
    pub(crate) address: String,
    pub(crate) seconds_left: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SshGuardView {
    pub(crate) enabled: bool,
    /// False when it is on, but the server's SSH log cannot be read.
    pub(crate) watching: bool,
    /// The longest blocks first; `total` counts those left out here too.
    pub(crate) blocked: Vec<SshBlocked>,
    pub(crate) total: u32,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SshGuardChange {
    pub(crate) enabled: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SshUnblock {
    /// As in `blocked`, or one address in it.
    pub(crate) address: String,
}

impl From<SshGuardState> for SshGuardView {
    fn from(s: SshGuardState) -> Self {
        let blocked = s.blocked.iter().map(|b| SshBlocked {
            address: b.net.to_string(),
            seconds_left: b.seconds_left,
        });
        Self {
            enabled: s.enabled,
            watching: s.watching,
            blocked: blocked.collect(),
            total: s.total,
        }
    }
}

async fn ask(state: &AppState, op: SshGuardOp) -> ApiResult<Json<SshGuardView>> {
    let now = access(state)?.guard(op).await.map_err(refused)?;
    Ok(Json(now.into()))
}

#[utoipa::path(get, path = "/api/firewall/ssh", tag = "firewall",
    responses((status = 200, body = SshGuardView), (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The helper runs without a firewall"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn get_ssh_guard(
    State(state): State<AppState>,
    _auth: Authed,
) -> ApiResult<Json<SshGuardView>> {
    ask(&state, SshGuardOp::Status).await
}

#[utoipa::path(put, path = "/api/firewall/ssh", tag = "firewall", request_body = SshGuardChange,
    responses((status = 200, body = SshGuardView),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn put_ssh_guard(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<SshGuardChange>,
) -> ApiResult<Json<SshGuardView>> {
    auth.require(RiskLevel::High, state.now())?;
    let enabled = req.enabled;
    let now = ask(&state, SshGuardOp::Set(SetSshGuard { enabled })).await?;
    let detail = if enabled { "turn on" } else { "turn off" };
    state.audit(&auth.username, "firewall.ssh_guard", "host", detail)?;
    Ok(now)
}

#[utoipa::path(post, path = "/api/firewall/ssh/unblock", tag = "firewall", request_body = SshUnblock,
    responses((status = 200, body = SshGuardView),
        (status = 400, body = ErrorBody, description = "Not one address"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn unblock_ssh(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<SshUnblock>,
) -> ApiResult<Json<SshGuardView>> {
    auth.require(RiskLevel::High, state.now())?;
    let net = IpNet::parse(req.address.trim()).map_err(ApiError::bad)?;
    let now = ask(&state, SshGuardOp::Release(ReleaseSsh { net })).await?;
    state.audit(
        &auth.username,
        "firewall.ssh_unblock",
        "host",
        &net.to_string(),
    )?;
    Ok(now)
}
