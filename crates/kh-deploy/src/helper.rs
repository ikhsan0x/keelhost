//! Client side of the panel ↔ helper socket.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kh_protocol::{
    ErrorCode, FRAME_HEADER_LEN, OkDetail, Operation, Outcome, Request, decode_len,
    decode_response, encode_frame,
};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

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
    next_id: AtomicU64,
}

impl HelperClient {
    /// `timeout` must cover the slowest operation (an image pull).
    pub fn new(socket: PathBuf, timeout: Duration) -> Self {
        Self {
            socket,
            timeout,
            next_id: AtomicU64::new(1),
        }
    }

    async fn exchange(&self, request: &Request) -> Result<OkDetail, HelperError> {
        let unavailable = |e: std::io::Error| HelperError::Unavailable(e.to_string());
        let mut stream = UnixStream::connect(&self.socket)
            .await
            .map_err(unavailable)?;
        let frame = encode_frame(request).map_err(|e| HelperError::Protocol(e.to_string()))?;
        stream.write_all(&frame).await.map_err(unavailable)?;
        let mut header = [0u8; FRAME_HEADER_LEN];
        stream.read_exact(&mut header).await.map_err(unavailable)?;
        let len = decode_len(header).map_err(|e| HelperError::Protocol(e.to_string()))?;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.map_err(unavailable)?;
        let response = decode_response(&body).map_err(|e| HelperError::Protocol(e.to_string()))?;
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
}

impl Helper for HelperClient {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = Request::new(id, op);
        tokio::time::timeout(self.timeout, self.exchange(&request))
            .await
            .map_err(|_| HelperError::Unavailable("timed out".into()))?
    }
}
