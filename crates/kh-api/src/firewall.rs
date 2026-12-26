//! The host firewall page (ADR-0022). The rules live with the root helper,
//! not in the panel's database: the panel shows them and asks for changes,
//! and the helper decides.

use axum::Json;
use axum::extract::State;
use kh_core::RiskLevel;
use kh_deploy::{FirewallAccess, FirewallOp, HelperError};
use kh_protocol::{
    AllowRule, ApplyFirewall, BlockRule, ErrorCode, FirewallRules, FirewallState, IpNet, PortRange,
    RuleNote, Transport, TrialRef,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// Most characters of a change that go into the audit log.
const MAX_DETAIL: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PortTransport {
    Tcp,
    Udp,
}

impl From<PortTransport> for Transport {
    fn from(t: PortTransport) -> Self {
        match t {
            PortTransport::Tcp => Transport::Tcp,
            PortTransport::Udp => Transport::Udp,
        }
    }
}

impl From<Transport> for PortTransport {
    fn from(t: Transport) -> Self {
        match t {
            Transport::Tcp => PortTransport::Tcp,
            Transport::Udp => PortTransport::Udp,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenPort {
    pub(crate) transport: PortTransport,
    pub(crate) first: u16,
    /// The same as `first` for a single port.
    pub(crate) last: u16,
    /// Addresses or networks that may connect; empty means everyone.
    pub(crate) from: Vec<String>,
    pub(crate) note: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockedAddress {
    /// An IP address or a network such as `203.0.113.0/24`.
    pub(crate) address: String,
    pub(crate) note: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FirewallSettings {
    pub(crate) enabled: bool,
    pub(crate) allow: Vec<OpenPort>,
    pub(crate) block: Vec<BlockedAddress>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ListeningPort {
    pub(crate) transport: PortTransport,
    pub(crate) port: u16,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FirewallTrial {
    /// Send this back to keep or undo the change.
    pub(crate) trial: u64,
    /// After this the helper goes back to the earlier rules by itself.
    pub(crate) seconds_left: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FirewallView {
    /// Send this as `base` with a change.
    pub(crate) revision: u64,
    /// The rules in use, confirmed or on trial.
    pub(crate) settings: FirewallSettings,
    pub(crate) trial: Option<FirewallTrial>,
    /// False when the kernel does not have these rules right now.
    pub(crate) loaded: bool,
    /// Always open while the firewall is on, for every address.
    pub(crate) ssh_ports: Vec<u16>,
    /// Always open while the firewall is on, except for blocked addresses.
    pub(crate) web_ports: Vec<u16>,
    /// Ports that programs on the server listen on beyond loopback.
    pub(crate) listening: Vec<ListeningPort>,
    /// ufw is on too, so an open port also needs a ufw rule.
    pub(crate) ufw: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FirewallChange {
    /// `revision` of the settings that were edited.
    pub(crate) base: u64,
    pub(crate) settings: FirewallSettings,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FirewallTrialRef {
    pub(crate) trial: u64,
}

impl From<FirewallState> for FirewallView {
    fn from(s: FirewallState) -> Self {
        let settings = FirewallSettings {
            enabled: s.rules.enabled,
            allow: s
                .rules
                .allow
                .into_iter()
                .map(|r| OpenPort {
                    transport: r.transport.into(),
                    first: r.ports.first,
                    last: r.ports.last,
                    from: r.from.iter().map(IpNet::to_string).collect(),
                    note: r.note.into(),
                })
                .collect(),
            block: s
                .rules
                .block
                .into_iter()
                .map(|b| BlockedAddress {
                    address: b.net.to_string(),
                    note: b.note.into(),
                })
                .collect(),
        };
        Self {
            revision: s.revision,
            settings,
            trial: s.trial.map(|t| FirewallTrial {
                trial: t.trial,
                seconds_left: t.seconds_left,
            }),
            loaded: s.loaded,
            ssh_ports: s.ssh_ports,
            web_ports: FirewallRules::WEB_PORTS.to_vec(),
            listening: s
                .listening
                .into_iter()
                .map(|l| ListeningPort {
                    transport: l.transport.into(),
                    port: l.port,
                })
                .collect(),
            ufw: s.ufw,
        }
    }
}

/// Only the form of each value is checked here. Which rules are allowed is
/// the helper's decision, and its reason reaches the page as it is.
fn rules(settings: FirewallSettings) -> ApiResult<FirewallRules> {
    let net = |raw: &str| IpNet::parse(raw.trim()).map_err(ApiError::bad);
    let note = |raw: &str| RuleNote::parse(raw.trim()).map_err(ApiError::bad);
    Ok(FirewallRules {
        enabled: settings.enabled,
        allow: settings
            .allow
            .into_iter()
            .map(|r| {
                Ok(AllowRule {
                    transport: r.transport.into(),
                    ports: PortRange {
                        first: r.first,
                        last: r.last,
                    },
                    from: r.from.iter().map(|n| net(n)).collect::<ApiResult<_>>()?,
                    note: note(&r.note)?,
                })
            })
            .collect::<ApiResult<_>>()?,
        block: settings
            .block
            .into_iter()
            .map(|b| {
                Ok(BlockRule {
                    net: net(&b.address)?,
                    note: note(&b.note)?,
                })
            })
            .collect::<ApiResult<_>>()?,
    })
}

/// What a change does, for the audit log. Notes stay out of it.
fn describe(old: &FirewallRules, new: &FirewallRules) -> String {
    let port = |r: &AllowRule| {
        let from: Vec<String> = r.from.iter().map(IpNet::to_string).collect();
        let from = if from.is_empty() {
            "everyone".to_owned()
        } else {
            from.join(" ")
        };
        format!("{} {} for {from}", r.transport.as_str(), r.ports)
    };
    let opened = |r: &FirewallRules| r.allow.iter().map(port).collect::<Vec<_>>();
    let blocked = |r: &FirewallRules| r.block.iter().map(|b| b.net.to_string()).collect();
    let mut out = Vec::new();
    if old.enabled != new.enabled {
        out.push(if new.enabled { "turn on" } else { "turn off" }.to_owned());
    }
    let mut compare = |verbs: [&str; 2], old: Vec<String>, new: Vec<String>| {
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|x| !b.contains(x)).cloned().collect()
        };
        for (verb, items) in verbs.iter().zip([only(&new, &old), only(&old, &new)]) {
            out.extend(items.iter().map(|i| format!("{verb} {i}")));
        }
    };
    compare(["open", "close"], opened(old), opened(new));
    compare(["block", "unblock"], blocked(old), blocked(new));
    out.join("; ").chars().take(MAX_DETAIL).collect()
}

async fn ask(state: &AppState, op: FirewallOp) -> ApiResult<FirewallState> {
    access(state)?.run(op).await.map_err(refused)
}

pub(crate) fn access(state: &AppState) -> ApiResult<&dyn FirewallAccess> {
    let missing = || ApiError::Upstream("the firewall is not available".into());
    state.firewall.as_deref().ok_or_else(missing)
}

/// The helper's reasons reach the page as they are.
pub(crate) fn refused(e: HelperError) -> ApiError {
    match e {
        HelperError::Refused {
            code: ErrorCode::InvariantViolation,
            message,
            ..
        } => ApiError::BadRequest(message),
        HelperError::Refused {
            code: ErrorCode::Conflict,
            message,
            ..
        } => ApiError::Conflict(message),
        e => ApiError::Upstream(e.to_string()),
    }
}

#[utoipa::path(get, path = "/api/firewall", tag = "firewall",
    responses((status = 200, body = FirewallView), (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The helper runs without a firewall"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn get_firewall(
    State(state): State<AppState>,
    _auth: Authed,
) -> ApiResult<Json<FirewallView>> {
    Ok(Json(ask(&state, FirewallOp::Status).await?.into()))
}

#[utoipa::path(put, path = "/api/firewall", tag = "firewall", request_body = FirewallChange,
    responses((status = 200, body = FirewallView, description = "In use, on trial until it is confirmed"),
        (status = 400, body = ErrorBody, description = "A rule the helper does not allow"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody, description = "Another change is waiting, or the settings changed since"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn put_firewall(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<FirewallChange>,
) -> ApiResult<Json<FirewallView>> {
    auth.require(RiskLevel::High, state.now())?;
    let rules = rules(req.settings)?;
    let before = ask(&state, FirewallOp::Status).await?.rules;
    let detail = describe(&before, &rules);
    let change = ApplyFirewall {
        base: req.base,
        rules,
    };
    let now = ask(&state, FirewallOp::Apply(change)).await?;
    state.audit(&auth.username, "firewall.apply", "host", &detail)?;
    Ok(Json(now.into()))
}

/// No step-up: the change it keeps already had one, and a confirmation
/// that waits for a code may come too late.
#[utoipa::path(post, path = "/api/firewall/confirm", tag = "firewall", request_body = FirewallTrialRef,
    responses((status = 200, body = FirewallView, description = "Saved"),
        (status = 409, body = ErrorBody, description = "Too late; the earlier rules are back"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn confirm_firewall(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<FirewallTrialRef>,
) -> ApiResult<Json<FirewallView>> {
    let op = FirewallOp::Confirm(TrialRef { trial: req.trial });
    let now = ask(&state, op).await?;
    state.audit(&auth.username, "firewall.confirm", "host", "")?;
    Ok(Json(now.into()))
}

#[utoipa::path(post, path = "/api/firewall/revert", tag = "firewall", request_body = FirewallTrialRef,
    responses((status = 200, body = FirewallView, description = "The earlier rules are back"),
        (status = 409, body = ErrorBody, description = "Nothing was waiting"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn revert_firewall(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<FirewallTrialRef>,
) -> ApiResult<Json<FirewallView>> {
    let op = FirewallOp::Revert(TrialRef { trial: req.trial });
    let now = ask(&state, op).await?;
    state.audit(&auth.username, "firewall.revert", "host", "")?;
    Ok(Json(now.into()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn settings(json: serde_json::Value) -> FirewallRules {
        rules(serde_json::from_value(json).unwrap()).unwrap()
    }

    #[test]
    fn the_audit_log_names_what_changed() {
        let old = settings(serde_json::json!({
            "enabled": false,
            "allow": [{"transport": "tcp", "first": 8080, "last": 8080, "from": [], "note": "x"}],
            "block": [{"address": "198.51.100.7", "note": ""}],
        }));
        let new = settings(serde_json::json!({
            "enabled": true,
            "allow": [{"transport": "udp", "first": 5000, "last": 5010,
                "from": [" 203.0.113.9/24 "], "note": "secret plan"}],
            "block": [],
        }));
        assert_eq!(
            describe(&old, &new),
            "turn on; open udp 5000-5010 for 203.0.113.0/24; close tcp 8080 for everyone; \
             unblock 198.51.100.7"
        );
        assert_eq!(describe(&new, &new), "");
    }
}
