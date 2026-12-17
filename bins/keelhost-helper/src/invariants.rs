//! Invariants the helper enforces on its own, whatever the panel says.
//!
//! `kh-protocol` already rejects malformed values during parsing. These
//! checks are the second, independent layer: they encode policy that must
//! hold even if a compromised panel sends well-formed requests.

use std::collections::BTreeSet;

use kh_protocol::{ApplyRoute, Upstream};

/// Loopback ports a route may never target: the Caddy admin default and the
/// panel itself.
pub const RESERVED_LOOPBACK_PORTS: &[u16] = &[2019, 8470];

/// App names that would be confusing or collide with Keelhost's own routes.
pub const RESERVED_APP_NAMES: &[&str] = &["keelhost", "caddy", "helper", "panel", "admin"];

/// Prefix of every route id the helper manages. The helper never creates,
/// replaces or reads back a route outside this namespace.
pub const ROUTE_ID_PREFIX: &str = "kh-route-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation(pub String);

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn violation(msg: impl Into<String>) -> Result<(), Violation> {
    Err(Violation(msg.into()))
}

pub fn check_apply_route(req: &ApplyRoute, allow_wildcard_hosts: bool) -> Result<(), Violation> {
    if RESERVED_APP_NAMES.contains(&req.app.as_str()) {
        return violation(format!("app name {:?} is reserved", req.app.as_str()));
    }
    if req.hosts.is_empty() {
        return violation("a route needs at least one host");
    }
    if req.hosts.len() > ApplyRoute::MAX_HOSTS {
        return violation(format!(
            "{} hosts exceeds the limit of {}",
            req.hosts.len(),
            ApplyRoute::MAX_HOSTS
        ));
    }
    let unique: BTreeSet<_> = req.hosts.iter().collect();
    if unique.len() != req.hosts.len() {
        return violation("duplicate host in route");
    }
    if !allow_wildcard_hosts && req.hosts.iter().any(|h| h.is_wildcard()) {
        return violation("wildcard hosts need the DNS-01 Caddy build, which is not enabled");
    }
    match req.upstream {
        Upstream::Loopback { port } => {
            if port < 1024 {
                return violation(format!("loopback upstream port {port} is privileged"));
            }
            if RESERVED_LOOPBACK_PORTS.contains(&port) {
                return violation(format!("loopback upstream port {port} is reserved"));
            }
        }
        Upstream::AppContainer { port } => {
            if port == 0 {
                return violation("container upstream port must be non-zero");
            }
        }
    }
    Ok(())
}

/// Caddy route id for an app. Derived here, never taken from the request.
pub fn route_id(app: &kh_protocol::AppName) -> String {
    format!("{ROUTE_ID_PREFIX}{}", app.as_str())
}

/// Dial target for an upstream. Containers are reached by their name on the
/// app's own network; loopback targets are always 127.0.0.1, never 0.0.0.0.
pub fn dial_target(app: &kh_protocol::AppName, upstream: &Upstream) -> String {
    match upstream {
        Upstream::Loopback { port } => format!("127.0.0.1:{port}"),
        Upstream::AppContainer { port } => format!("kh-app-{}:{port}", app.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{AppName, Hostname};

    fn req(app: &str, hosts: &[&str], upstream: Upstream) -> ApplyRoute {
        ApplyRoute {
            app: AppName::parse(app).unwrap(),
            hosts: hosts.iter().map(|h| Hostname::parse(h).unwrap()).collect(),
            upstream,
        }
    }

    #[test]
    fn accepts_a_normal_route() {
        let r = req(
            "blog",
            &["blog.example.com"],
            Upstream::AppContainer { port: 80 },
        );
        assert_eq!(check_apply_route(&r, false), Ok(()));
        let r = req(
            "blog",
            &["blog.example.com"],
            Upstream::Loopback { port: 3000 },
        );
        assert_eq!(check_apply_route(&r, false), Ok(()));
    }

    #[test]
    fn rejects_policy_violations() {
        let cases = [
            req(
                "keelhost",
                &["a.example.com"],
                Upstream::Loopback { port: 3000 },
            ),
            req("blog", &[], Upstream::Loopback { port: 3000 }),
            req(
                "blog",
                &["a.example.com", "a.example.com"],
                Upstream::Loopback { port: 3000 },
            ),
            req(
                "blog",
                &["*.example.com"],
                Upstream::Loopback { port: 3000 },
            ),
            req("blog", &["a.example.com"], Upstream::Loopback { port: 22 }),
            req(
                "blog",
                &["a.example.com"],
                Upstream::Loopback { port: 2019 },
            ),
            req(
                "blog",
                &["a.example.com"],
                Upstream::Loopback { port: 8470 },
            ),
            req(
                "blog",
                &["a.example.com"],
                Upstream::AppContainer { port: 0 },
            ),
        ];
        for c in cases {
            assert!(check_apply_route(&c, false).is_err(), "{c:?}");
        }
    }

    #[test]
    fn too_many_hosts_is_rejected() {
        let hosts: Vec<String> = (0..17).map(|i| format!("h{i}.example.com")).collect();
        let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let r = req("blog", &refs, Upstream::Loopback { port: 3000 });
        assert!(check_apply_route(&r, false).is_err());
    }

    #[test]
    fn wildcard_allowed_only_when_enabled() {
        let r = req(
            "blog",
            &["*.example.com"],
            Upstream::Loopback { port: 3000 },
        );
        assert_eq!(check_apply_route(&r, true), Ok(()));
    }

    #[test]
    fn dial_targets_never_bind_all_interfaces() {
        let app = AppName::parse("blog").unwrap();
        assert_eq!(
            dial_target(&app, &Upstream::Loopback { port: 3000 }),
            "127.0.0.1:3000"
        );
        assert_eq!(
            dial_target(&app, &Upstream::AppContainer { port: 80 }),
            "kh-app-blog:80"
        );
        assert_eq!(route_id(&app), "kh-route-blog");
    }
}
