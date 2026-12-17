//! Socket server: bind, authenticate peers, read frames, dispatch.
//!
//! Connections are served one at a time. Caddy and firewall changes must
//! not interleave, and the panel is the only client, so a sequential loop
//! is both simpler and safer than a thread per connection.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};

use kh_protocol::{
    ErrorCode, FRAME_HEADER_LEN, OkDetail, Operation, ProtocolError, Request, Response, decode_len,
    decode_request, encode_frame,
};

use crate::caddy::{CaddyAdmin, CaddyError};
use crate::config::Config;
use crate::docker::{DockerApi, DockerError};
use crate::invariants;
use crate::peer::{self, PeerCred};

#[derive(Debug)]
pub struct Server {
    config: Config,
    caddy: CaddyAdmin,
    docker: DockerApi,
}

impl Server {
    pub fn new(config: Config) -> Self {
        let caddy = CaddyAdmin::new(
            &config.caddy_admin_socket,
            &config.caddy_server,
            config.io_timeout,
        );
        let docker = DockerApi::new(
            &config.docker_socket,
            config.io_timeout,
            config.pull_timeout,
        );
        Self {
            config,
            caddy,
            docker,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Binds the socket with a restrictive umask, then widens it to the
    /// configured mode and group. A stale socket is replaced; any other file
    /// at that path is an error.
    pub fn bind(&self) -> std::io::Result<UnixListener> {
        let path = &self.config.socket_path;
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(path)?,
            Ok(_) => {
                return Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let old = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o177));
        let bound = UnixListener::bind(path);
        rustix::process::umask(old);
        let listener = bound?;
        if let Some(gid) = self.config.socket_gid {
            std::os::unix::fs::chown(path, None, Some(gid))?;
        }
        std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(self.config.socket_mode),
        )?;
        Ok(listener)
    }

    /// Accept loop. Never returns unless accepting itself fails.
    pub fn serve(&self, listener: &UnixListener) -> std::io::Result<()> {
        loop {
            let (stream, _) = listener.accept()?;
            self.handle_connection(stream);
        }
    }

    /// Authenticates the peer and serves requests until EOF, an error, or
    /// the per-connection request limit.
    pub fn handle_connection(&self, mut stream: UnixStream) {
        let cred = match peer::peer_cred(&stream) {
            Ok(c) => c,
            Err(e) => {
                log(format_args!("rejected connection: SO_PEERCRED failed: {e}"));
                return;
            }
        };
        if !peer::is_allowed(&cred, &self.config.allowed_uids) {
            // No response: an unauthorized peer learns nothing about the protocol.
            log(format_args!(
                "rejected connection from uid={} pid={}: not in allowed uids",
                cred.uid, cred.pid
            ));
            return;
        }
        let timeout = Some(self.config.io_timeout);
        if stream.set_read_timeout(timeout).is_err() || stream.set_write_timeout(timeout).is_err() {
            return;
        }
        for _ in 0..self.config.max_requests_per_connection {
            let response = match read_request(&mut stream) {
                Ok(Some(req)) => self.dispatch(&cred, &req),
                Ok(None) => return,
                Err(ReadError::Io(e)) => {
                    log(format_args!("uid={} connection dropped: {e}", cred.uid));
                    return;
                }
                Err(ReadError::Protocol(e)) => {
                    let code = match e {
                        ProtocolError::UnsupportedVersion { .. } => ErrorCode::UnsupportedVersion,
                        _ => ErrorCode::Malformed,
                    };
                    log(format_args!("uid={} bad request: {e}", cred.uid));
                    // The stream may be out of sync now; answer once and close.
                    let _ = write_response(&mut stream, &Response::err(0, code, e.to_string()));
                    return;
                }
            };
            if write_response(&mut stream, &response).is_err() {
                return;
            }
        }
    }

    /// Runs one validated request. Every path through here is logged.
    pub fn dispatch(&self, cred: &PeerCred, req: &Request) -> Response {
        let resp = match self.run(&req.op) {
            Ok(detail) => Response::ok(req.id, detail),
            Err((code, message)) => Response::err(req.id, code, message),
        };
        let result = match &resp.outcome {
            kh_protocol::Outcome::Ok(_) => "ok".to_owned(),
            kh_protocol::Outcome::Err { code, .. } => format!("{code:?}"),
        };
        log(format_args!(
            "uid={} pid={} id={} op={} result={result}",
            cred.uid,
            cred.pid,
            req.id,
            req.op.name()
        ));
        resp
    }

    /// Checks the invariants for `op`, then performs it.
    fn run(&self, op: &Operation) -> Result<OkDetail, (ErrorCode, String)> {
        let ports = &self.config.app_port_range;
        match op {
            Operation::Ping => Ok(OkDetail::Pong),
            Operation::CaddyApplyRoute(args) => {
                invariants::check_apply_route(args, self.config.allow_wildcard_hosts, ports)
                    .map_err(violation)?;
                let (route_id, change) = self.caddy.apply_route(args).map_err(caddy_err)?;
                Ok(OkDetail::RouteApplied { route_id, change })
            }
            Operation::CaddyRemoveRoute(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let existed = self.caddy.remove_route(&args.app).map_err(caddy_err)?;
                Ok(OkDetail::RouteRemoved { existed })
            }
            Operation::DockerPullImage(args) => {
                invariants::check_pull(&args.image).map_err(violation)?;
                let digest = self.docker.pull_image(&args.image).map_err(docker_err)?;
                Ok(OkDetail::ImagePulled { digest })
            }
            Operation::DockerEnsureNetwork(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let (network, created) =
                    self.docker.ensure_network(&args.app).map_err(docker_err)?;
                Ok(OkDetail::NetworkReady { network, created })
            }
            Operation::DockerRunApp(args) => {
                invariants::check_run_app(args, ports).map_err(violation)?;
                let (container, container_id) = self.docker.run_app(args).map_err(docker_err)?;
                Ok(OkDetail::AppStarted {
                    container,
                    container_id,
                })
            }
            Operation::DockerRemoveAppContainer(args) => {
                check_app_deployment(args)?;
                let existed = self
                    .docker
                    .remove_app_container(&args.app, args.deployment)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppRemoved { existed })
            }
            Operation::DockerAppStatus(args) => {
                check_app_deployment(args)?;
                let (state, restart_count, oom_killed) = self
                    .docker
                    .app_status(&args.app, args.deployment)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppStatus {
                    state,
                    restart_count,
                    oom_killed,
                })
            }
            Operation::DockerStats => {
                invariants::check_stats();
                let (containers, truncated) = self.docker.stats().map_err(docker_err)?;
                Ok(OkDetail::ContainerStats {
                    containers,
                    truncated,
                })
            }
        }
    }
}

type OpError = (ErrorCode, String);

fn violation(v: invariants::Violation) -> OpError {
    (ErrorCode::InvariantViolation, v.to_string())
}

fn check_app_deployment(args: &kh_protocol::AppDeployment) -> Result<(), OpError> {
    invariants::check_app(&args.app).map_err(violation)?;
    invariants::check_deployment(args.deployment).map_err(violation)
}

fn caddy_err(e: CaddyError) -> OpError {
    match e {
        CaddyError::HostConflict { .. } => (ErrorCode::Conflict, e.to_string()),
        _ => (ErrorCode::Upstream, e.to_string()),
    }
}

fn docker_err(e: DockerError) -> OpError {
    match e {
        DockerError::Conflict(_) | DockerError::NotManaged(_) => {
            (ErrorCode::Conflict, e.to_string())
        }
        _ => (ErrorCode::Upstream, e.to_string()),
    }
}

#[derive(Debug)]
enum ReadError {
    Io(std::io::Error),
    Protocol(ProtocolError),
}

/// Reads one frame. `Ok(None)` means the peer closed cleanly between frames.
fn read_request(stream: &mut UnixStream) -> Result<Option<Request>, ReadError> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    match stream.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(ReadError::Io(e)),
    }
    let len = decode_len(header).map_err(ReadError::Protocol)?;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).map_err(ReadError::Io)?;
    decode_request(&body).map(Some).map_err(ReadError::Protocol)
}

fn write_response(stream: &mut UnixStream, resp: &Response) -> std::io::Result<()> {
    let frame = encode_frame(resp).map_err(std::io::Error::other)?;
    stream.write_all(&frame)?;
    stream.flush()
}

/// Logs to stderr; systemd/journald adds timestamps and the unit name.
fn log(args: std::fmt::Arguments<'_>) {
    eprintln!("keelhost-helper: {args}");
}
