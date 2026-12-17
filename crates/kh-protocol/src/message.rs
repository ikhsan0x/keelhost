use serde::{Deserialize, Serialize};

use crate::{AppName, EnvVar, Hostname, ImageDigest, ImageRef, Limits, ProtocolError, Upstream};

/// Bumped on any incompatible change. Both sides must match exactly.
pub const PROTOCOL_VERSION: u16 = 3;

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
    /// Remove one app's Caddy route.
    #[serde(rename = "caddy.remove_route")]
    CaddyRemoveRoute(AppRef),
    /// Pull an image and report the digest it resolved to.
    #[serde(rename = "docker.pull_image")]
    DockerPullImage(PullImage),
    /// Create the app's own bridge network if it does not exist.
    #[serde(rename = "docker.ensure_network")]
    DockerEnsureNetwork(AppRef),
    /// Create and start one deployment's container with the P0 hardening.
    #[serde(rename = "docker.run_app")]
    DockerRunApp(RunApp),
    /// Stop and remove one deployment's container (never volumes).
    #[serde(rename = "docker.remove_app_container")]
    DockerRemoveAppContainer(AppDeployment),
    /// Read one deployment container's state.
    #[serde(rename = "docker.app_status")]
    DockerAppStatus(AppDeployment),
    /// Resource counters of every Keelhost-managed container. Read-only.
    #[serde(rename = "docker.stats")]
    DockerStats,
}

impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Operation::Ping => "helper.ping",
            Operation::CaddyApplyRoute(_) => "caddy.apply_route",
            Operation::CaddyRemoveRoute(_) => "caddy.remove_route",
            Operation::DockerPullImage(_) => "docker.pull_image",
            Operation::DockerEnsureNetwork(_) => "docker.ensure_network",
            Operation::DockerRunApp(_) => "docker.run_app",
            Operation::DockerRemoveAppContainer(_) => "docker.remove_app_container",
            Operation::DockerAppStatus(_) => "docker.app_status",
            Operation::DockerStats => "docker.stats",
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppRef {
    pub app: AppName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDeployment {
    pub app: AppName,
    /// Deployment number, unique per app and never reused.
    pub deployment: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullImage {
    pub image: ImageRef,
}

/// Everything the helper needs to start one deployment. There is no field
/// for mounts, capabilities, privileged mode, host networking or a bind
/// address: the helper fixes those itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunApp {
    pub app: AppName,
    pub deployment: u64,
    /// Must be pinned by digest (the result of `docker.pull_image`).
    pub image: ImageRef,
    /// Port the app listens on inside the container.
    pub container_port: u16,
    /// Port published on 127.0.0.1 for Caddy. Never on 0.0.0.0.
    pub host_port: u16,
    pub limits: Limits,
    pub env: Vec<EnvVar>,
}

impl RunApp {
    pub const MAX_ENV: usize = 64;
}

/// Coarse container state, as Docker reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Created,
    Running,
    Restarting,
    Paused,
    Exited,
    Dead,
    /// No such container.
    Missing,
    Other,
}

/// Raw counters for one managed container. Counters are cumulative since
/// the container started; the panel turns them into rates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerSample {
    pub app: AppName,
    pub deployment: u64,
    pub state: ContainerState,
    pub restart_count: u32,
    pub oom_killed: bool,
    /// Total CPU time used, in nanoseconds.
    pub cpu_ns: u64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub pids: u32,
}

impl ContainerSample {
    /// Upper bound on samples per answer, so the answer always fits a frame.
    pub const MAX_PER_ANSWER: usize = 128;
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
    RouteRemoved {
        existed: bool,
    },
    ImagePulled {
        digest: ImageDigest,
    },
    NetworkReady {
        network: String,
        created: bool,
    },
    AppStarted {
        container: String,
        container_id: String,
    },
    AppRemoved {
        existed: bool,
    },
    AppStatus {
        state: ContainerState,
        restart_count: u32,
        oom_killed: bool,
    },
    ContainerStats {
        containers: Vec<ContainerSample>,
        /// True when more managed containers exist than fit one answer.
        truncated: bool,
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
            r#"{"version":3,"id":7,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000}}}}"#
        );
    }

    #[test]
    fn rejects_other_versions_before_parsing_the_rest() {
        let body = br#"{"version":4,"id":1,"op":{"name":"future.op"}}"#;
        assert!(matches!(
            decode_request(body),
            Err(ProtocolError::UnsupportedVersion {
                got: 4,
                supported: 3
            })
        ));
    }

    #[test]
    fn rejects_unknown_operations_and_fields() {
        for body in [
            r#"{"version":3,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#,
            r#"{"version":3,"id":1,"op":{"name":"helper.ping"},"admin":true}"#,
            r#"{"version":3,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000},"raw":"{}"}}}"#,
            r#"{"version":3,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"../etc","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000}}}}"#,
            r#"{"version":3,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["169.254.169.254"],"upstream":{"kind":"loopback","port":3000}}}}"#,
        ] {
            assert!(decode_request(body.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn run_app_rejects_unsafe_extras() {
        let base = r#"{"app":"blog","deployment":3,"image":"nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","container_port":8080,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":256},"env":[]"#;
        let wrap = |args: &str| {
            format!(r#"{{"version":3,"id":1,"op":{{"name":"docker.run_app","args":{args}}}}}"#)
        };
        let ok = wrap(&format!("{base}}}"));
        assert!(decode_request(ok.as_bytes()).is_ok(), "{ok}");
        for extra in [
            r#","privileged":true"#,
            r#","binds":["/:/host"]"#,
            r#","network_mode":"host""#,
            r#","host_ip":"0.0.0.0""#,
            r#","cap_add":["SYS_ADMIN"]"#,
        ] {
            let body = wrap(&format!("{base}{extra}}}"));
            assert!(decode_request(body.as_bytes()).is_err(), "{extra}");
        }
        let bad_env = wrap(&format!(
            "{}}}",
            base.replace(r#""env":[]"#, r#""env":[{"name":"A=B","value":"x"}]"#)
        ));
        assert!(decode_request(bad_env.as_bytes()).is_err());
    }

    #[test]
    fn debug_output_redacts_env_values() {
        let body = r#"{"version":3,"id":1,"op":{"name":"docker.run_app","args":{"app":"blog","deployment":3,"image":"nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","container_port":8080,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":256},"env":[{"name":"API_KEY","value":"canary-7f3a"}]}}}"#;
        let req = decode_request(body.as_bytes()).unwrap();
        assert!(!format!("{req:?}").contains("canary-7f3a"));
    }

    #[test]
    fn stats_answer_for_the_maximum_fits_one_frame() {
        let big = ContainerSample {
            app: AppName::parse(&"a".repeat(AppName::MAX_LEN)).unwrap(),
            deployment: 999_999_999,
            state: ContainerState::Restarting,
            restart_count: u32::MAX,
            oom_killed: true,
            cpu_ns: u64::MAX,
            mem_bytes: u64::MAX,
            mem_limit_bytes: u64::MAX,
            net_rx_bytes: u64::MAX,
            net_tx_bytes: u64::MAX,
            blk_read_bytes: u64::MAX,
            blk_write_bytes: u64::MAX,
            pids: u32::MAX,
        };
        let resp = Response::ok(
            u64::MAX,
            OkDetail::ContainerStats {
                containers: vec![big; ContainerSample::MAX_PER_ANSWER],
                truncated: true,
            },
        );
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn stats_takes_no_arguments() {
        let ok = br#"{"version":3,"id":1,"op":{"name":"docker.stats"}}"#;
        assert_eq!(decode_request(ok).unwrap().op, Operation::DockerStats);
        let extra = br#"{"version":3,"id":1,"op":{"name":"docker.stats","args":{"all":true}}}"#;
        assert!(decode_request(extra).is_err());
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
