//! Client side of the panel ↔ helper socket.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kh_protocol::{
    ErrorCode, FRAME_HEADER_LEN, OkDetail, Operation, Outcome, ProtocolError, Request, decode_len,
    decode_response, encode_frame,
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

mod transfer;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HelperError {
    /// The socket is missing, refused the connection or timed out.
    #[error("the root helper is unavailable: {0}")]
    Unavailable(String),
    /// The helper answered with an error.
    #[error("the helper refused {op}: {message}")]
    Refused {
        op: &'static str,
        code: ErrorCode,
        message: String,
    },
    #[error("bad answer from the helper: {0}")]
    Protocol(String),
    /// The other side of a volume transfer stopped, which says why.
    #[error("the transfer broke off")]
    Interrupted,
}

impl HelperError {
    /// Worth retrying: the helper was down or Docker/Caddy hiccuped.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            HelperError::Unavailable(_)
                | HelperError::Refused {
                    code: ErrorCode::Upstream,
                    ..
                }
        )
    }
}

/// Anything that can execute helper operations. [`HelperClient`] talks to
/// the real socket; tests use an in-memory fake.
pub trait Helper: Send + Sync + 'static {
    fn call(&self, op: Operation) -> impl Future<Output = Result<OkDetail, HelperError>> + Send;
}

#[derive(Debug)]
pub struct HelperClient {
    socket: PathBuf,
    timeout: Duration,
    build_timeout: Duration,
    next_id: AtomicU64,
}

impl HelperClient {
    /// `timeout` must cover the slowest operation other than a build (an
    /// image pull). Builds use the same limit unless
    /// [`HelperClient::with_build_timeout`] sets a longer one.
    pub fn new(socket: PathBuf, timeout: Duration) -> Self {
        Self {
            socket,
            timeout,
            build_timeout: timeout,
            next_id: AtomicU64::new(1),
        }
    }

    /// Must be longer than the helper's own build timeout, so the helper
    /// reports a stuck build instead of the panel giving up first.
    pub fn with_build_timeout(mut self, timeout: Duration) -> Self {
        self.build_timeout = timeout;
        self
    }

    fn request(&self, op: Operation) -> Request {
        Request::new(self.next_id.fetch_add(1, Ordering::Relaxed), op)
    }

    async fn send(&self, request: &Request) -> Result<UnixStream, HelperError> {
        let mut stream = UnixStream::connect(&self.socket)
            .await
            .map_err(unavailable)?;
        let frame = encode_frame(request).map_err(protocol)?;
        stream.write_all(&frame).await.map_err(unavailable)?;
        Ok(stream)
    }

    async fn exchange(&self, request: &Request) -> Result<OkDetail, HelperError> {
        read_answer(&mut self.send(request).await?, request).await
    }
}

fn unavailable(e: std::io::Error) -> HelperError {
    HelperError::Unavailable(e.to_string())
}

fn protocol(e: ProtocolError) -> HelperError {
    HelperError::Protocol(e.to_string())
}

async fn read_answer(
    stream: &mut (impl AsyncRead + Unpin),
    request: &Request,
) -> Result<OkDetail, HelperError> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    stream.read_exact(&mut header).await.map_err(unavailable)?;
    let mut body = vec![0u8; decode_len(header).map_err(protocol)?];
    stream.read_exact(&mut body).await.map_err(unavailable)?;
    let response = decode_response(&body).map_err(protocol)?;
    if response.id != request.id {
        return Err(HelperError::Protocol("response id does not match".into()));
    }
    match response.outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, message } => Err(HelperError::Refused {
            op: request.op.name(),
            code,
            message,
        }),
    }
}

impl Helper for HelperClient {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let timeout = match op {
            Operation::DockerBuildImage(_) => self.build_timeout,
            // A dump may take the helper up to an hour.
            Operation::DatabaseDump(_) => self.timeout + Duration::from_secs(3600),
            // A large image on a slow disk can take a minute, and there may
            // be hundreds the first time.
            Operation::DockerCleanImages(_) => self.timeout + Duration::from_secs(3600),
            // The helper ends the task; this only covers what comes on top.
            Operation::DockerRunTask(ref t) => {
                self.timeout + Duration::from_secs(u64::from(t.timeout_secs))
            }
            _ => self.timeout,
        };
        let request = self.request(op);
        tokio::time::timeout(timeout, self.exchange(&request))
            .await
            .map_err(|_| HelperError::Unavailable("timed out".into()))?
    }
}
