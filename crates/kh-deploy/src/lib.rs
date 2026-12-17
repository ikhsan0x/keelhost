//! Deploy workflow. This crate turns domain values (`kh-core`) into typed
//! helper requests (`kh-protocol`); it never talks to Docker or Caddy itself.

use kh_core::App;
use kh_protocol::{AppName, ApplyRoute, Hostname, Operation, Request, Upstream};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DeployError {
    #[error("app has no domains to route")]
    NoDomains,
    #[error("invalid value for the helper protocol: {0}")]
    InvalidForProtocol(String),
}

/// Builds the `caddy.apply_route` request for an app's container upstream.
pub fn route_request(id: u64, app: &App) -> Result<Request, DeployError> {
    if app.domains.is_empty() {
        return Err(DeployError::NoDomains);
    }
    let hosts = app
        .domains
        .iter()
        .map(|d| Hostname::parse(d).map_err(DeployError::InvalidForProtocol))
        .collect::<Result<Vec<_>, _>>()?;
    let name = AppName::parse(app.slug.as_str()).map_err(DeployError::InvalidForProtocol)?;
    Ok(Request::new(
        id,
        Operation::CaddyApplyRoute(ApplyRoute {
            app: name,
            hosts,
            upstream: Upstream::AppContainer {
                port: app.internal_port,
            },
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_core::{AppSlug, Source};

    fn app(domains: &[&str]) -> App {
        App {
            slug: AppSlug::parse("blog").unwrap(),
            source: Source::OciImage {
                reference: "ghcr.io/example/blog:1".into(),
            },
            domains: domains.iter().map(|s| s.to_string()).collect(),
            internal_port: 8080,
        }
    }

    #[test]
    fn builds_route_request() {
        let req = route_request(1, &app(&["blog.example.com"])).unwrap();
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""upstream":{"kind":"app_container","port":8080}"#));
    }

    #[test]
    fn rejects_bad_domains() {
        assert_eq!(route_request(1, &app(&[])), Err(DeployError::NoDomains));
        assert!(route_request(1, &app(&["localhost"])).is_err());
    }
}
