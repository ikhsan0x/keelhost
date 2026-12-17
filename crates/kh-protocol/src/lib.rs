//! Wire protocol between the non-root panel (`keelhost`) and the root
//! helper (`keelhost-helper`).
//!
//! * Every message carries an explicit protocol version.
//! * Every argument is a validated type: invalid values fail to deserialize,
//!   so the helper never sees a raw string where a hostname is expected.
//! * Frames are length-prefixed (u32, big endian) JSON, capped at
//!   [`MAX_FRAME_LEN`].
//!
//! This crate is pure (no I/O, no Tokio). Callers own the socket; this
//! crate only turns bytes into messages and back.

mod error;
mod frame;
mod message;
mod types;

pub use error::ProtocolError;
pub use frame::{FRAME_HEADER_LEN, MAX_FRAME_LEN, decode_len, encode_frame};
pub use message::{
    ApplyRoute, ErrorCode, OkDetail, Operation, Outcome, PROTOCOL_VERSION, Request, Response,
    RouteChange, decode_request, decode_response,
};
pub use types::{AppName, Hostname, Upstream};
