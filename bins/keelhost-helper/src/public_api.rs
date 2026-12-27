//! `caddy.set_public_api`: the one route that leads from the internet to the
//! panel (ADR-0035). The panel names the host and nothing else. Which
//! requests get through, and to which port, is fixed here, so a panel that
//! was taken over cannot use this to publish its own pages or another
//! service on this server.

use kh_protocol::{Hostname, RouteChange, SetPublicApi};
use serde_json::{Value, json};

use crate::caddy::{CaddyAdmin, CaddyError};

/// Not in the `kh-route-` namespace, so no app's name can collide with it.
pub const ROUTE_ID: &str = "kh-public-api";

/// Where the route leads. The panel's own port (8470) is never a target.
pub const PORT: u16 = SetPublicApi::PORT;

/// What gets through, as method and path. To Caddy a `*` at the end is
/// anything and one in the middle a single segment. The panel's listener
/// checks again, and exactly.
pub const OPEN: &[(&str, &str)] = &[
    ("POST", "/hooks/*"),
    ("POST", "/api/apps/*/deploy"),
    ("GET", "/api/jobs/*"),
];

pub fn route_json(host: &Hostname) -> Value {
    let open: Vec<Value> = OPEN
        .iter()
        .map(|(method, path)| {
            // Tokens and signatures only travel encrypted.
            json!({ "method": [method], "path": [path], "protocol": "https" })
        })
        .collect();
    json!({
        "@id": ROUTE_ID,
        "match": [{ "host": [host.as_str()] }],
        "handle": [{
            "handler": "subroute",
            "routes": [
                {
                    "match": open,
                    "handle": [
                        { "handler": "request_body", "max_size": SetPublicApi::MAX_BODY },
                        {
                            "handler": "reverse_proxy",
                            // Whatever a browser holds for the panel stays out.
                            "headers": { "request": { "delete": ["Cookie"] } },
                            "upstreams": [{ "dial": format!("127.0.0.1:{PORT}") }]
                        }
                    ],
                    "terminal": true
                },
                { "handle": [{ "handler": "static_response", "status_code": 404 }] }
            ]
        }],
        "terminal": true
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    Opened(RouteChange),
    /// Whether it was open.
    Closed(bool),
}

pub fn set(caddy: &CaddyAdmin, req: &SetPublicApi) -> Result<Changed, CaddyError> {
    match &req.host {
        Some(host) => caddy
            .put_route(ROUTE_ID, std::slice::from_ref(host), &route_json(host))
            .map(Changed::Opened),
        None => caddy.delete_route(ROUTE_ID).map(Changed::Closed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::{CLOSED_PORTS, ROUTE_ID_PREFIX};

    #[test]
    fn only_the_listed_requests_reach_the_second_port() {
        let route = route_json(&Hostname::parse("hooks.example.com").unwrap());
        assert_eq!(route["match"], json!([{ "host": ["hooks.example.com"] }]));
        let inner = route["handle"][0]["routes"].as_array().unwrap();
        assert_eq!(inner.len(), 2);
        let matches = inner[0]["match"].as_array().unwrap();
        assert_eq!(matches.len(), OPEN.len());
        for m in matches {
            assert_eq!(m["protocol"], "https", "{m}");
            assert_eq!(m["method"].as_array().unwrap().len(), 1, "{m}");
            assert_eq!(m["path"].as_array().unwrap().len(), 1, "{m}");
        }
        let proxy = inner[0]["handle"].as_array().unwrap().last().unwrap();
        assert_eq!(proxy["upstreams"], json!([{ "dial": "127.0.0.1:8471" }]));
        assert_eq!(proxy["headers"]["request"]["delete"], json!(["Cookie"]));
        assert!(inner[1].get("match").is_none(), "everything else");
        assert_eq!(inner[1]["handle"][0]["status_code"], 404);
    }

    #[test]
    fn neither_port_of_the_panel_opens_any_other_way() {
        assert!(!ROUTE_ID.starts_with(ROUTE_ID_PREFIX));
        assert!(!crate::config::DEFAULT_APP_PORT_RANGE.contains(&PORT));
        assert!(CLOSED_PORTS.iter().any(|(port, _)| *port == PORT));
    }
}
