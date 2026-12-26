//! Server settings and the Cloudflare integration.

use std::net::{Ipv4Addr, Ipv6Addr};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use kh_core::RiskLevel;
use kh_deploy::{CLOUDFLARE_NAME, CLOUDFLARE_SCOPE, settings as keys};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerAddresses {
    /// Public IPv4 that app domains should point to.
    pub public_ipv4: Option<String>,
    pub public_ipv6: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Settings {
    #[serde(flatten)]
    pub(crate) addresses: ServerAddresses,
    /// True when a Cloudflare token is stored. The token is never returned.
    pub(crate) cloudflare_configured: bool,
    /// True when an alert webhook is stored. The URL is never returned.
    pub(crate) alerts_webhook_configured: bool,
    /// The name under which the internet reaches webhooks and deploys with
    /// an API token. Null while that is closed.
    pub(crate) public_api_host: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloudflareToken {
    /// API token with Zone:Read and Zone:DNS:Edit for the zones to manage.
    pub(crate) token: String,
}

#[utoipa::path(get, path = "/api/settings", tag = "settings",
    responses((status = 200, body = Settings), (status = 401, body = ErrorBody)))]
pub(crate) async fn get_settings(
    State(state): State<AppState>,
    _auth: Caller,
) -> ApiResult<Json<Settings>> {
    Ok(Json(Settings {
        addresses: ServerAddresses {
            public_ipv4: state.store.setting(keys::PUBLIC_IPV4)?,
            public_ipv6: state.store.setting(keys::PUBLIC_IPV6)?,
        },
        cloudflare_configured: state
            .store
            .secret(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME)?
            .is_some(),
        alerts_webhook_configured: state
            .store
            .secret(kh_deploy::WEBHOOK_SCOPE, kh_deploy::WEBHOOK_NAME)?
            .is_some(),
        public_api_host: state.store.setting(keys::PUBLIC_API_HOST)?,
    }))
}

fn store_ip(
    state: &AppState,
    key: &str,
    value: Option<String>,
    public: impl Fn(&str) -> bool,
) -> ApiResult<()> {
    match value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
        Some(v) if public(&v) => Ok(state.store.set_setting(key, &v)?),
        Some(v) => Err(ApiError::bad(format!("{v} is not a public address"))),
        None => Ok(state.store.delete_setting(key)?),
    }
}

fn public_v4(s: &str) -> bool {
    s.parse::<Ipv4Addr>().is_ok_and(|ip| {
        !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast())
    })
}

fn public_v6(s: &str) -> bool {
    s.parse::<Ipv6Addr>().is_ok_and(|ip| {
        let seg = ip.segments()[0];
        !(ip.is_loopback()
            || ip.is_unspecified()
            || (seg & 0xfe00) == 0xfc00
            || (seg & 0xffc0) == 0xfe80)
    })
}

#[utoipa::path(put, path = "/api/settings/addresses", tag = "settings", request_body = ServerAddresses,
    responses((status = 204), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(crate) async fn put_addresses(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<ServerAddresses>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    store_ip(
        &state,
        keys::PUBLIC_IPV4,
        req.public_ipv4.clone(),
        public_v4,
    )?;
    store_ip(
        &state,
        keys::PUBLIC_IPV6,
        req.public_ipv6.clone(),
        public_v6,
    )?;
    let detail = format!("{:?} {:?}", req.public_ipv4, req.public_ipv6);
    state.audit(&auth.username, "settings.addresses", "", &detail)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(put, path = "/api/settings/cloudflare", tag = "settings", request_body = CloudflareToken,
    responses((status = 204, description = "Token verified and stored encrypted"),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(crate) async fn put_cloudflare(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<CloudflareToken>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    let token = req.token.trim();
    if token.is_empty() || token.len() > 256 || !token.chars().all(|c| c.is_ascii_graphic()) {
        return Err(ApiError::bad(
            "that does not look like a Cloudflare API token",
        ));
    }
    let client = kh_cloudflare::Client::new(&state.config.cloudflare_api, token)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    client.verify_token().await.map_err(|e| match e {
        kh_cloudflare::CloudflareError::Transport(m) => ApiError::Upstream(m),
        other => ApiError::bad(format!("Cloudflare did not accept the token: {other}")),
    })?;
    let sealed = state
        .key
        .seal(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME, token.as_bytes())?;
    state
        .store
        .put_secret(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME, &sealed, state.now())?;
    state.audit(&auth.username, "settings.cloudflare.set", "", "")?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/settings/cloudflare", tag = "settings",
    responses((status = 204), (status = 403, body = ErrorBody)))]
pub(crate) async fn delete_cloudflare(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    state
        .store
        .delete_secret(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME)?;
    state.audit(&auth.username, "settings.cloudflare.delete", "", "")?;
    Ok(StatusCode::NO_CONTENT)
}
