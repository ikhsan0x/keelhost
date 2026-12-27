//! `caddy.apply_route` and `caddy.remove_route`: manage one app's route
//! through the Caddy admin API, which listens on a 0600 Unix socket that only
//! root and the `caddy` user can open. The route to the panel itself is in
//! [`crate::public_api`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use kh_protocol::{AppName, ApplyRoute, Hostname, RouteChange};
use serde_json::{Value, json};

use crate::http1::{self, HttpError};
use crate::invariants::{ROUTE_ID_PREFIX, dial_target, route_id};
use crate::web_protection::{self, SERVER_LIMITS, limit_json};

#[derive(Debug)]
pub enum CaddyError {
    Http(HttpError),
    Status { status: u16, body: String },
    BadJson(String),
    NotBootstrapped(String),
    HostConflict { host: String, route_id: String },
    VerifyFailed(String),
}

impl std::fmt::Display for CaddyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaddyError::Http(e) => write!(f, "{e}"),
            CaddyError::Status { status, body } => write!(f, "Caddy returned {status}: {body}"),
            CaddyError::BadJson(m) => write!(f, "unexpected JSON from Caddy: {m}"),
            CaddyError::NotBootstrapped(s) => {
                write!(
                    f,
                    "Caddy server {s:?} has no routes array; run the installer bootstrap"
                )
            }
            CaddyError::HostConflict { host, route_id } => {
                write!(f, "host {host} is already routed by {route_id}")
            }
            CaddyError::VerifyFailed(m) => write!(f, "read-back verification failed: {m}"),
        }
    }
}

impl std::error::Error for CaddyError {}

impl From<HttpError> for CaddyError {
    fn from(e: HttpError) -> Self {
        CaddyError::Http(e)
    }
}

/// Builds the Caddy JSON route for a validated request.
pub fn route_json(req: &ApplyRoute) -> Value {
    let hosts: Vec<&str> = req.hosts.iter().map(|h| h.as_str()).collect();
    json!({
        "@id": route_id(&req.app),
        "match": [{ "host": hosts }],
        "handle": web_protection::handlers(&req.protection, json!({
            "handler": "reverse_proxy",
            "upstreams": [{ "dial": dial_target(&req.app, &req.upstream) }]
        })),
        "terminal": true
    })
}

#[derive(Debug, Clone)]
pub struct CaddyAdmin {
    socket: PathBuf,
    server: String,
    timeout: Duration,
}

impl CaddyAdmin {
    pub fn new(socket: impl AsRef<Path>, server: &str, timeout: Duration) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            server: server.to_owned(),
            timeout,
        }
    }

    fn server_path(&self) -> String {
        format!("/config/apps/http/servers/{}", self.server)
    }

    fn routes_path(&self) -> String {
        format!("{}/routes", self.server_path())
    }

    /// Caddy keeps the configuration it was first started with, so servers
    /// from before these limits get them here.
    fn set_limits(&self, server: &Value) -> Result<(), CaddyError> {
        for (name, value) in SERVER_LIMITS {
            let want = limit_json(value);
            if server.get(name) != Some(&want) {
                let path = format!("{}/{name}", self.server_path());
                self.call("POST", &path, Some(&want))?;
            }
        }
        Ok(())
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CaddyError> {
        let bytes = body.map(|b| b.to_string().into_bytes());
        let resp = http1::request(&self.socket, method, path, bytes.as_deref(), self.timeout)?;
        if !resp.is_success() {
            return Err(CaddyError::Status {
                status: resp.status,
                body: String::from_utf8_lossy(&resp.body)
                    .chars()
                    .take(512)
                    .collect(),
            });
        }
        if resp.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(|e| CaddyError::BadJson(e.to_string()))
    }

    /// Creates or replaces the app's route.
    pub fn apply_route(&self, req: &ApplyRoute) -> Result<(String, RouteChange), CaddyError> {
        let id = route_id(&req.app);
        debug_assert!(id.starts_with(ROUTE_ID_PREFIX));
        let change = self.put_route(&id, &req.hosts, &route_json(req))?;
        Ok((id, change))
    }

    /// Creates or replaces one route, refusing to steal a host that another
    /// route already serves, then reads the route back to verify it.
    pub(crate) fn put_route(
        &self,
        id: &str,
        hosts: &[Hostname],
        desired: &Value,
    ) -> Result<RouteChange, CaddyError> {
        let server = self.call("GET", &self.server_path(), None)?;
        let Some(routes) = server.get("routes").and_then(Value::as_array) else {
            return Err(CaddyError::NotBootstrapped(self.server.clone()));
        };

        let mut exists = false;
        for route in routes {
            let other_id = route
                .get("@id")
                .and_then(Value::as_str)
                .unwrap_or("(unnamed)");
            if other_id == id {
                exists = true;
                continue;
            }
            for host in route_hosts(route) {
                if hosts.iter().any(|h| h.as_str() == host) {
                    return Err(CaddyError::HostConflict {
                        host: host.to_owned(),
                        route_id: other_id.to_owned(),
                    });
                }
            }
        }

        self.set_limits(&server)?;
        let change = if exists {
            self.call("PATCH", &format!("/id/{id}"), Some(desired))?;
            RouteChange::Replaced
        } else {
            // Insert at the front: the bootstrap config ends with a catch-all
            // 404 route that must stay last.
            self.call("PUT", &format!("{}/0", self.routes_path()), Some(desired))?;
            RouteChange::Created
        };

        let actual = self.call("GET", &format!("/id/{id}"), None)?;
        if actual != *desired {
            return Err(CaddyError::VerifyFailed(format!(
                "route {id} in Caddy differs from what was applied"
            )));
        }
        Ok(change)
    }
}

impl CaddyAdmin {
    /// Deletes the app's route. Returns whether it existed.
    pub fn remove_route(&self, app: &AppName) -> Result<bool, CaddyError> {
        self.delete_route(&route_id(app))
    }

    pub(crate) fn delete_route(&self, id: &str) -> Result<bool, CaddyError> {
        let resp = http1::request(
            &self.socket,
            "DELETE",
            &format!("/id/{id}"),
            None,
            self.timeout,
        )?;
        if resp.is_success() {
            return Ok(true);
        }
        // Caddy answers an unknown @id with 404 (older builds: 400 "unknown object ID").
        let body = String::from_utf8_lossy(&resp.body);
        if resp.status == 404 || (resp.status == 400 && body.contains("unknown object ID")) {
            return Ok(false);
        }
        Err(CaddyError::Status {
            status: resp.status,
            body: body.chars().take(512).collect(),
        })
    }
}

/// All hostnames a Caddy route matches on.
fn route_hosts(route: &Value) -> Vec<&str> {
    route
        .get("match")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("host").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{Upstream, WebProtection};

    #[test]
    fn route_json_shape() {
        let req = ApplyRoute {
            app: AppName::parse("blog").unwrap(),
            hosts: vec![Hostname::parse("blog.example.com").unwrap()],
            upstream: Upstream::AppContainer { port: 8080 },
            protection: WebProtection {
                enabled: false,
                allow_from: Vec::new(),
            },
        };
        assert_eq!(
            route_json(&req),
            json!({
                "@id": "kh-route-blog",
                "match": [{"host": ["blog.example.com"]}],
                "handle": [{"handler": "reverse_proxy", "upstreams": [{"dial": "kh-app-blog:8080"}]}],
                "terminal": true
            })
        );
    }

    #[test]
    fn extracts_hosts_from_routes() {
        let r = json!({"match": [{"host": ["a.com", "b.com"]}, {"path": ["/x"]}]});
        assert_eq!(route_hosts(&r), vec!["a.com", "b.com"]);
        assert!(route_hosts(&json!({})).is_empty());
    }
}
