use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("frame of {0} bytes exceeds the {max} byte limit", max = crate::MAX_FRAME_LEN)]
    FrameTooLarge(usize),
    #[error("empty frame")]
    EmptyFrame,
    #[error("unsupported protocol version {got}; this side speaks {supported}")]
    UnsupportedVersion { got: u16, supported: u16 },
    #[error("malformed message: {0}")]
    Malformed(#[from] serde_json::Error),
}
