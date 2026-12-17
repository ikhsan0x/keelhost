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
use crate::invariants;
use crate::peer::{self, PeerCred};

#[derive(Debug)]
pub struct Server {
    config: Config,
    caddy: CaddyAdmin,
}

impl Server {
    pub fn new(config: Config) -> Self {
        let caddy = CaddyAdmin::new(
            &config.caddy_admin_socket,
            &config.caddy_server,
            config.io_timeout,
        );
        Self { config, caddy }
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
        let resp = match &req.op {
            Operation::Ping => Response::ok(req.id, OkDetail::Pong),
            Operation::CaddyApplyRoute(args) => {
                if let Err(v) =
                    invariants::check_apply_route(args, self.config.allow_wildcard_hosts)
                {
                    Response::err(req.id, ErrorCode::InvariantViolation, v.to_string())
                } else {
                    match self.caddy.apply_route(args) {
                        Ok((route_id, change)) => {
                            Response::ok(req.id, OkDetail::RouteApplied { route_id, change })
                        }
                        Err(e @ CaddyError::HostConflict { .. }) => {
                            Response::err(req.id, ErrorCode::Conflict, e.to_string())
                        }
                        Err(e) => Response::err(req.id, ErrorCode::Upstream, e.to_string()),
                    }
                }
            }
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
