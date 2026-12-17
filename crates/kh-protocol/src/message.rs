use serde::{Deserialize, Serialize};

use crate::{AppName, Hostname, ProtocolError, Upstream};

/// Bumped on any incompatible change. Both sides must match exactly.
pub const PROTOCOL_VERSION: u16 = 1;

/// Panel -> helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u16,
    /// Correlation id chosen by the caller; echoed in the response.
    pub id: u64,
    pub op: Operation,
}

impl Request {
    pub fn new(id: u64, op: Operation) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            op,
        }
    }
}

/// The helper's allowlist. Adding an operation means adding a variant here,
/// an invariant check in the helper, and a regression test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", content = "args", deny_unknown_fields)]
pub enum Operation {
    /// Liveness check; touches nothing.
    #[serde(rename = "helper.ping")]
    Ping,
    /// Create or replace the Caddy route for one app.
    #[serde(rename = "caddy.apply_route")]
    CaddyApplyRoute(ApplyRoute),
}

impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Operation::Ping => "helper.ping",
            Operation::CaddyApplyRoute(_) => "caddy.apply_route",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRoute {
    pub app: AppName,
    pub hosts: Vec<Hostname>,
    pub upstream: Upstream,
}

impl ApplyRoute {
    /// Upper bound on hostnames per app route.
    pub const MAX_HOSTS: usize = 16;
}

/// Helper -> panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u16,
    pub id: u64,
    pub outcome: Outcome,
}

impl Response {
    pub fn ok(id: u64, detail: OkDetail) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            outcome: Outcome::Ok(detail),
        }
    }

    pub fn err(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            outcome: Outcome::Err {
                code,
                message: message.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Ok(OkDetail),
    Err { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OkDetail {
    Pong,
    RouteApplied {
        route_id: String,
        change: RouteChange,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteChange {
    Created,
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedVersion,
    Malformed,
    InvariantViolation,
    Conflict,
    Upstream,
    Internal,
}

/// Only the version field, read before the full parse so that a newer peer
/// gets "unsupported version" instead of a confusing parse error.
#[derive(Deserialize)]
struct VersionProbe {
    version: u16,
}

fn check_version(body: &[u8]) -> Result<(), ProtocolError> {
    let probe: VersionProbe = serde_json::from_slice(body)?;
    if probe.version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion {
            got: probe.version,
            supported: PROTOCOL_VERSION,
        });
    }
    Ok(())
}

/// Parses a frame body (without the length prefix) into a request.
pub fn decode_request(body: &[u8]) -> Result<Request, ProtocolError> {
    if body.len() > crate::MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    check_version(body)?;
    Ok(serde_json::from_slice(body)?)
}

/// Parses a frame body (without the length prefix) into a response.
pub fn decode_response(body: &[u8]) -> Result<Response, ProtocolError> {
    if body.len() > crate::MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    check_version(body)?;
    Ok(serde_json::from_slice(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_HEADER_LEN, encode_frame};

    fn sample() -> Request {
        Request::new(
            7,
            Operation::CaddyApplyRoute(ApplyRoute {
                app: AppName::parse("blog").unwrap(),
                hosts: vec![Hostname::parse("blog.example.com").unwrap()],
                upstream: Upstream::Loopback { port: 3000 },
            }),
        )
    }

    #[test]
    fn request_round_trips_through_a_frame() {
        let req = sample();
        let frame = encode_frame(&req).unwrap();
        let back = decode_request(&frame[FRAME_HEADER_LEN..]).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn wire_format_is_stable() {
        let json = serde_json::to_string(&sample()).unwrap();
        assert_eq!(
            json,
            r#"{"version":1,"id":7,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000}}}}"#
        );
    }

    #[test]
    fn rejects_other_versions_before_parsing_the_rest() {
        let body = br#"{"version":2,"id":1,"op":{"name":"future.op"}}"#;
        assert!(matches!(
            decode_request(body),
            Err(ProtocolError::UnsupportedVersion {
                got: 2,
                supported: 1
            })
        ));
    }

    #[test]
    fn rejects_unknown_operations_and_fields() {
        for body in [
            r#"{"version":1,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#,
            r#"{"version":1,"id":1,"op":{"name":"helper.ping"},"admin":true}"#,
            r#"{"version":1,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000},"raw":"{}"}}}"#,
            r#"{"version":1,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"../etc","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000}}}}"#,
            r#"{"version":1,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["169.254.169.254"],"upstream":{"kind":"loopback","port":3000}}}}"#,
        ] {
            assert!(decode_request(body.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn ping_round_trips() {
        let req = Request::new(1, Operation::Ping);
        let json = serde_json::to_vec(&req).unwrap();
        assert_eq!(decode_request(&json).unwrap(), req);
    }

    proptest::proptest! {
        #[test]
        fn decoding_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            let _ = decode_request(&bytes);
            let _ = decode_response(&bytes);
        }
    }
}
